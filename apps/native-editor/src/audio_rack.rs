//! Audio rack display panel (T559): effect rows (name, kind, enabled
//! checkbox, bypass) and an add-effect menu, as pure view state over
//! [`crate::model::AudioRack`] / [`crate::model::AudioRackEffect`].
//!
//! **State only in the panel — no DSP here.** This module runs no
//! audio processing itself (no nodes, filters or worklets): the
//! panel (and the [`STATE_ONLY_NOTE`] it shows) edits rack state in
//! place only, and no live-preview consumer is claimed. The one
//! export consumer is `audio_mixdown` (S1, T2887 audit): its
//! extractor snapshots track/master racks through
//! [`audio_fx_filter_chain`] into the mixdown `-af` graph (string
//! building only — see that builder's docs for the mapped subset
//! and limits). Feed an audio path via
//! [`AudioRackPanelState::apply_to_model`] /
//! [`AudioRackView::to_model`] output; the web engine's live/offline
//! rack (`packages/core/src/audio/track-audio-rack.ts`) is where the
//! actual processing lives in the web editor.
//!
//! Model mapping (fields read from `model.rs`):
//!
//! | model field | view field |
//! |-------------|------------|
//! | `AudioRackEffect.id` | [`AudioRackEffectView::id`] |
//! | `AudioRackEffect.effect_type` (wire `"type"`) | [`AudioRackEffectView::kind`] (raw string, open union) |
//! | `AudioRackEffect.bypassed` | [`AudioRackEffectView::enabled`] = `!bypassed` |
//! | `AudioRackEffect.params` | [`AudioRackEffectView::params`] (cloned, untouched) |
//! | `AudioRackEffect.automation` / `extra` | [`AudioRackEffectView::automation`] / [`AudioRackEffectView::extra`] (cloned, untouched; T3074) |
//! | `AudioRack.effects` / `volume` / `pan` | [`AudioRackView`] fields, same names |
//! | `AudioRack.extra` | [`AudioRackView::extra`] (cloned, untouched; T3074) |
//!
//! `AudioRackEffect` has no name or enabled field in the model: the
//! display name is the kind's core label (see
//! [`AudioRackEffectKind::label`]) and "enabled" is exactly
//! `!bypassed` — there is deliberately only one stored bool in the
//! view, so the enabled checkbox and the bypass toggle can never
//! disagree. Unknown kinds (the model type is an open `String` union)
//! are preserved verbatim: their name falls back to the raw kind
//! string and [`AudioRackEffectView::known_kind`] returns `None`.
//! `automation` / `extra` are not edited here but are carried
//! verbatim on the view (T3074, presets format v2): they survive a
//! round trip through [`AudioRackEffectView::apply_to_model`] (the
//! same pattern as `captions.rs`) and through
//! [`AudioRackEffectView::to_model`], which now emits the view's own
//! carriers instead of minting empty ones. A view built by
//! [`AudioRackEffectView::new`] carries `automation: None` /
//! `extra: {}`, and `apply_to_model` then preserves the base
//! effect's carriers exactly as before.
//!
//! Known kinds: the 22 strings of `AudioRackEffectType` in
//! `packages/core/src/types/timeline.ts`, in
//! `AUDIO_RACK_EFFECT_TYPES` order from
//! `packages/core/src/audio/track-audio-rack.ts`
//! (`gain, eq, compressor, limiter, reverb, delay, noiseReduction`,
//! then the repair types, then the creative types). Labels are the
//! `label` fields of `AUDIO_RACK_EFFECT_DEFINITIONS` there (repair
//! labels from `audio/repair/repair-definitions.ts`, creative labels
//! from `audio/creative/creative-fx-definitions.ts`). Per-kind
//! parameter defaults *are* ported for effects added from the menu
//! ([`default_rack_effect_params`]): new slots are seeded with the
//! web spec defaults, including `noiseReduction.focus =
//! "balanced"`. The one documented-default omission is compressor
//! `keySource`, which has no web default and stays absent (=
//! unkeyed); no known kind seeds empty `params`.
//!
//! Parameter editors (T2921, closing the T2887 audit's 0/81 editable
//! gap): each *enabled* row expands to one control per param in the
//! kind's spec table ([`rack_effect_param_specs`] — the 81 web
//! `RackParamSpec` / `RepairParamSpec` / `CreativeParamSpec` entries
//! from the three definition files above, with labels, ranges, steps
//! and units). Sliders are [`egui::DragValue`]s over the spec range,
//! `options` params (distortion / channel-map modes) and the
//! `noiseReduction.focus` string are combo boxes, `toggle` params are
//! checkboxes over their 0/1 values, and the compressor `keySource`
//! string is a text field. Reads/writes go through
//! [`AudioRackEffectView::param_f64`] / [`AudioRackEffectView::set_param_f64`]
//! (clamp to the spec range, discrete params rounded — the web
//! `sanitize*Params` rules, via the same clamp/fallback core as
//! `rack_param_f64`); a no-click render writes nothing, so sparse or
//! out-of-spec stored params are carried faithfully until edited.
//! Unknown kinds have no spec table and keep their params verbatim
//! with no invented controls.
//!
//! Factory per-effect presets (T3042, ports web's repair presets):
//! the 8 repair kinds carry static named presets transcribed from
//! `packages/core/src/audio/repair/repair-definitions.ts:58-166`
//! (24 entries; see [`rack_repair_presets`]). Choosing one in the
//! param editors' `Presets` combo partial-merges only the preset's
//! listed params over the current ones through the sanitizing
//! setters above — unlisted params keep their current values —
//! matching web's `sanitizeRepairParams(type, { ...draft,
//! ...preset.params })` in `RepairEffectEditor.tsx:93-114`. The
//! picker lives inside the enabled-only expansion, so a bypassed
//! row hides it like every other param editor (web shows its
//! Select even when bypassed; that divergence is kept on purpose,
//! per the T3041 audit). Built-in and creative kinds have no
//! factory presets, exactly as on the web.
//!
//! Wire-up in the app crate: hold an [`AudioRackPanelState`] (seeded
//! with [`AudioRackPanelState::from_model`] from a track's
//! `audio_rack` or the timeline's `master_audio_rack`), call
//! [`render_audio_rack_panel`] each frame, and convert back with
//! [`AudioRackPanelState::apply_to_model`] when saving/applying:
//!
//! ```ignore
//! egui::SidePanel::right("audio_rack_panel").show(ctx, |ui| {
//!     ui.heading("Audio Rack");
//!     audio_rack::render_audio_rack_panel(ui, &mut self.audio_rack);
//! });
//! let model_rack = self.audio_rack.apply_to_model(original_rack);
//! ```
//!
//! The panel itself renders no heading: the host supplies one (the
//! inspector's "Audio effects" section and the mixer window's
//! master-rack section are the compiled callers), so a hosted view
//! shows a single heading, not two.
//!
//! Chain presets: the panel's Presets section saves/loads/deletes
//! named racks via [`save_rack_preset`] / [`load_rack_preset`] /
//! [`delete_rack_preset`] at [`rack_presets_path`]. The render path
//! shows only the cached [`AudioRackPanelState::preset_names`] list
//! (it never hits the filesystem per frame, and a no-click render
//! mutates nothing), so the host must call
//! [`AudioRackPanelState::refresh_presets`] when it opens the
//! panel — an app follow-up outside this module, exactly like
//! `export_dialog`'s preset picker. Saves/deletes made from the
//! panel refresh the cache themselves.
//!
//! Chain-preset semantics are native-only (T3041 audit P0; the web
//! editor has no chain presets — its only rack presets are the
//! factory per-effect ones above): a preset file entry is a plain
//! [`AudioRackView`] (`kind`/`enabled`), not the web/model
//! `AudioRack` shape (`type`/`bypassed`), so files do not
//! round-trip between apps. A saved preset includes the rack's
//! `volume`/`pan`, and loading one writes them onto the target
//! rack (kept deliberately; documented here and in the section's
//! hover text).
//!
//! Preset file format v2 (T3074, implementing the T3041 audit's
//! P3): saves write a versioned envelope
//! `{version: 2, presets: [{name, effects, volume, pan, extra?},
//! ...]}` ([`RACK_PRESETS_FILE_VERSION`]), where each effect entry
//! carries its `automation` lanes and `extra` verbatim alongside
//! `kind`/`enabled`/`params` (omitted when empty/`None`, so a rack
//! without them serializes exactly as in v1). Loads accept v2 and
//! the v1 shapes — the bare `name -> rack` object map the current
//! writer produced before v2, and a bare list of preset entries —
//! and refuse an envelope whose numeric `version` exceeds 2 with a
//! named error (see [`load_rack_preset`]). Because the view now
//! carries `automation`/`extra` (copied by `from_model`), saving a
//! preset preserves them end to end and applying a preset restores
//! them onto the target rack through `apply_to_model` (a preset
//! slot with no automation/`extra` keeps the target slot's, matched
//! by id, as before). Unknown kinds are preserved verbatim
//! natively, but a web-side open drops them. Loads are hardened by
//! [`sanitize_loaded_rack_preset`] (cap, dedup, spec-aware clamp,
//! automation finiteness filter — see [`load_rack_preset`]).
//!
//! Multi-clip mode: write-back is skipped by the app host for a
//! multi-selection, so chain-preset load/save there would be inert
//! (the panel then shows the first clip's track rack). The panel
//! cannot see the selection itself; the host marks it with
//! [`AudioRackPanelState::multi_clip_mode`], and while set the
//! chain Presets section is replaced by
//! [`MULTI_CLIP_PRESETS_REASON`] instead of inert controls.
//!
//! Master host (T3105, T3041 audit P5): the mixer window's master
//! section hosts this panel seeded by
//! [`rack_panel_state_for_master`] from
//! `Timeline.master_audio_rack` — the project-file carrier (not
//! Settings), so edits dirty through the ordinary project save.
//! Master is a single fixed target, never a multi-selection: the
//! host keeps `multi_clip_mode` off, so chain presets load/save
//! onto the master rack exactly as on a track rack (the preset
//! file itself is unchanged and stays global per-user).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use egui::{Button, RichText, TextEdit, Ui};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model;

/// Canonical honest-label text shown at the top of the panel (and
/// restated in the module docs): this panel edits state only.
pub const STATE_ONLY_NOTE: &str = "State only — no audio processing (DSP) is wired yet.";

/// Default per-rack effect cap from core
/// (`MAX_RACK_EFFECTS` in `track-audio-rack.ts`; core can reconfigure
/// it up to 32, which this prototype does not port). Additions stop
/// at the cap; effects already in a rack above it are still shown.
pub const MAX_RACK_EFFECTS: usize = 12;

/// One known rack-effect kind, mirroring `AudioRackEffectType` in
/// `packages/core/src/types/timeline.ts` exactly. [`Self::as_str`]
/// (and the serde spelling) is the core wire string, e.g.
/// `NoiseReduction` is `"noiseReduction"`, `BrickwallLimiter` is
/// `"brickwallLimiter"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AudioRackEffectKind {
    /// `"gain"`.
    #[default]
    #[serde(rename = "gain")]
    Gain,
    #[serde(rename = "eq")]
    Eq,
    #[serde(rename = "compressor")]
    Compressor,
    #[serde(rename = "limiter")]
    Limiter,
    #[serde(rename = "reverb")]
    Reverb,
    #[serde(rename = "delay")]
    Delay,
    #[serde(rename = "noiseReduction")]
    NoiseReduction,
    #[serde(rename = "deHum")]
    DeHum,
    #[serde(rename = "deClick")]
    DeClick,
    #[serde(rename = "deClip")]
    DeClip,
    #[serde(rename = "deEss")]
    DeEss,
    #[serde(rename = "deReverb")]
    DeReverb,
    #[serde(rename = "gate")]
    Gate,
    #[serde(rename = "brickwallLimiter")]
    BrickwallLimiter,
    #[serde(rename = "lowPass")]
    LowPass,
    #[serde(rename = "chorus")]
    Chorus,
    #[serde(rename = "flanger")]
    Flanger,
    #[serde(rename = "phaser")]
    Phaser,
    #[serde(rename = "distortion")]
    Distortion,
    #[serde(rename = "stereoWidth")]
    StereoWidth,
    #[serde(rename = "invertPolarity")]
    InvertPolarity,
    #[serde(rename = "channelMap")]
    ChannelMap,
}

/// Short alias for [`AudioRackEffectKind`].
pub type RackEffectKind = AudioRackEffectKind;

/// Every known kind, in core `AUDIO_RACK_EFFECT_TYPES` order.
pub const KNOWN_EFFECT_KINDS: [AudioRackEffectKind; 22] = [
    AudioRackEffectKind::Gain,
    AudioRackEffectKind::Eq,
    AudioRackEffectKind::Compressor,
    AudioRackEffectKind::Limiter,
    AudioRackEffectKind::Reverb,
    AudioRackEffectKind::Delay,
    AudioRackEffectKind::NoiseReduction,
    AudioRackEffectKind::DeHum,
    AudioRackEffectKind::DeClick,
    AudioRackEffectKind::DeClip,
    AudioRackEffectKind::DeEss,
    AudioRackEffectKind::DeReverb,
    AudioRackEffectKind::Gate,
    AudioRackEffectKind::BrickwallLimiter,
    AudioRackEffectKind::LowPass,
    AudioRackEffectKind::Chorus,
    AudioRackEffectKind::Flanger,
    AudioRackEffectKind::Phaser,
    AudioRackEffectKind::Distortion,
    AudioRackEffectKind::StereoWidth,
    AudioRackEffectKind::InvertPolarity,
    AudioRackEffectKind::ChannelMap,
];

impl AudioRackEffectKind {
    /// Every known kind, in core order (same list as
    /// [`KNOWN_EFFECT_KINDS`], for `AudioRackEffectKind::ALL` call sites).
    pub const ALL: &'static [AudioRackEffectKind; 22] = &KNOWN_EFFECT_KINDS;

    /// The exact core wire string, e.g. `"eq"`, `"noiseReduction"`,
    /// `"brickwallLimiter"`, `"channelMap"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gain => "gain",
            Self::Eq => "eq",
            Self::Compressor => "compressor",
            Self::Limiter => "limiter",
            Self::Reverb => "reverb",
            Self::Delay => "delay",
            Self::NoiseReduction => "noiseReduction",
            Self::DeHum => "deHum",
            Self::DeClick => "deClick",
            Self::DeClip => "deClip",
            Self::DeEss => "deEss",
            Self::DeReverb => "deReverb",
            Self::Gate => "gate",
            Self::BrickwallLimiter => "brickwallLimiter",
            Self::LowPass => "lowPass",
            Self::Chorus => "chorus",
            Self::Flanger => "flanger",
            Self::Phaser => "phaser",
            Self::Distortion => "distortion",
            Self::StereoWidth => "stereoWidth",
            Self::InvertPolarity => "invertPolarity",
            Self::ChannelMap => "channelMap",
        }
    }

    /// Alias for [`Self::as_str`]: the core wire string.
    pub fn wire_str(self) -> &'static str {
        self.as_str()
    }

    /// Parse a core wire string back into a kind (exact,
    /// case-sensitive; unknown spellings from a newer core are `None`
    /// here but still preserved by the view's raw `kind` string).
    pub fn from_wire_str(wire: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.as_str() == wire)
    }

    /// Human-readable display name: the `label` from core's
    /// `AUDIO_RACK_EFFECT_DEFINITIONS` (e.g. `Eq` is `"Parametric EQ"`,
    /// `LowPass` is `"Low-Pass Filter"`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Gain => "Gain",
            Self::Eq => "Parametric EQ",
            Self::Compressor => "Compressor",
            Self::Limiter => "Limiter",
            Self::Reverb => "Reverb",
            Self::Delay => "Delay",
            Self::NoiseReduction => "Noise Reduction",
            Self::DeHum => "DeHum",
            Self::DeClick => "DeClick",
            Self::DeClip => "DeClip",
            Self::DeEss => "DeEss",
            Self::DeReverb => "DeReverb",
            Self::Gate => "Gate",
            Self::BrickwallLimiter => "Brickwall Limiter",
            Self::LowPass => "Low-Pass Filter",
            Self::Chorus => "Chorus",
            Self::Flanger => "Flanger",
            Self::Phaser => "Phaser",
            Self::Distortion => "Distortion",
            Self::StereoWidth => "Stereo Width",
            Self::InvertPolarity => "Invert Polarity",
            Self::ChannelMap => "Channel Swap / Mono",
        }
    }
}

impl std::fmt::Display for AudioRackEffectKind {
    /// Formats as the core wire string, like [`AudioRackEffectKind::as_str`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for AudioRackEffectKind {
    type Err = ();

    /// Parses a core wire string; see [`Self::from_wire_str`]
    /// (inherent method, reached via `kind.parse()`).
    fn from_str(wire: &str) -> Result<Self, ()> {
        Self::from_wire_str(wire).ok_or(())
    }
}

/// Whether `wire` is one of the 22 known core kind strings. Pure.
pub fn is_known_effect_kind(wire: &str) -> bool {
    AudioRackEffectKind::from_wire_str(wire).is_some()
}

/// Display name for a raw kind string: the core label for known
/// kinds, the string itself for unknown ones (no invented labels).
/// Pure.
pub fn effect_kind_label(wire: &str) -> String {
    match AudioRackEffectKind::from_wire_str(wire) {
        Some(kind) => kind.label().to_string(),
        None => wire.to_string(),
    }
}

// ---------------------------------------------------------------------------
// View model + model conversion
// ---------------------------------------------------------------------------

/// One rack effect as shown/edited by the panel.
///
/// `kind` is the raw model `type` string (open union, preserved
/// verbatim even when unknown); `enabled` is the single stored
/// toggle and is exactly `!model.bypassed` — see
/// [`Self::is_bypassed`] / [`Self::set_bypassed`]. `params` is cloned
/// from the model; the panel edits it per-param through the spec
/// accessors ([`Self::param_f64`] / [`Self::set_param_f64`] and the
/// string-param helpers), which sanitize on write, while entries the
/// panel never touches (unknown keys, unknown kinds) carry back
/// verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioRackEffectView {
    /// Effect slot id (`model::AudioRackEffect.id`).
    pub id: String,
    /// Raw core wire kind, e.g. `"eq"` (`model::AudioRackEffect.effect_type`).
    pub kind: String,
    /// Enabled toggle; converts to `bypassed = !enabled` in the model.
    pub enabled: bool,
    /// Effect parameters, carried verbatim (`model::AudioRackEffect.params`).
    pub params: BTreeMap<String, Value>,
    /// Per-param automation lanes (`model::AudioRackEffect.automation`),
    /// carried verbatim and not edited here (T3074). `None` when the
    /// model carries no automation; omitted on serialize when
    /// `None`, so a lane-less effect serializes exactly as in the
    /// pre-v2 preset format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation: Option<BTreeMap<String, Vec<model::AutomationPoint>>>,
    /// Unknown effect keys (`model::AudioRackEffect.extra`, flattened
    /// in the model), carried verbatim under the `extra` key here
    /// and not edited here (T3074). Omitted on serialize when empty,
    /// so an extra-less effect serializes exactly as in v1.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

impl AudioRackEffectView {
    /// Faithful constructor: fields are stored as given, so a view
    /// built to mirror a model effect converts back unchanged.
    pub fn new(
        id: impl Into<String>,
        kind: impl Into<String>,
        enabled: bool,
        params: BTreeMap<String, Value>,
    ) -> Self {
        Self {
            id: id.into(),
            kind: kind.into(),
            enabled,
            params,
            automation: None,
            extra: BTreeMap::new(),
        }
    }

    /// View from a persistence-model effect (copies
    /// id/kind/params/automation/extra; `enabled = !bypassed`).
    pub fn from_model(effect: &model::AudioRackEffect) -> Self {
        Self {
            id: effect.id.clone(),
            kind: effect.effect_type.clone(),
            enabled: !effect.bypassed,
            params: effect.params.clone(),
            automation: effect.automation.clone(),
            extra: effect.extra.clone(),
        }
    }

    /// Persistence-model effect for this slot: `bypassed = !enabled`,
    /// with this view's `automation`/`extra` carried over (T3074; a
    /// view built by [`Self::new`] therefore still mints
    /// `automation: None`, `extra` empty). Prefer
    /// [`Self::apply_to_model`] when editing an existing slot.
    pub fn to_model(&self) -> model::AudioRackEffect {
        model::AudioRackEffect {
            id: self.id.clone(),
            effect_type: self.kind.clone(),
            params: self.params.clone(),
            bypassed: !self.enabled,
            automation: self.automation.clone(),
            extra: self.extra.clone(),
        }
    }

    /// Clone `base` with id/kind/params/enabled overwritten from this
    /// view (`bypassed = !enabled`). The view's `automation` wins
    /// when it is `Some(..)` and its `extra` wins when non-empty
    /// (T3074: a preset slot's lanes restore onto the target);
    /// otherwise the base slot's `automation`/`extra` are preserved,
    /// so `view.apply_to_model(original) == original` whenever the
    /// view came from `original` and was not edited.
    pub fn apply_to_model(&self, base: &model::AudioRackEffect) -> model::AudioRackEffect {
        let mut effect = base.clone();
        effect.id = self.id.clone();
        effect.effect_type = self.kind.clone();
        effect.params = self.params.clone();
        effect.bypassed = !self.enabled;
        if self.automation.is_some() {
            effect.automation = self.automation.clone();
        }
        if !self.extra.is_empty() {
            effect.extra = self.extra.clone();
        }
        effect
    }

    /// The typed kind when `kind` is a known core wire string;
    /// `None` for kinds this build does not know (still displayed
    /// and preserved via the raw string).
    pub fn known_kind(&self) -> Option<AudioRackEffectKind> {
        AudioRackEffectKind::from_wire_str(&self.kind)
    }

    /// Whether `kind` is one of the 22 known core kinds.
    pub fn is_known(&self) -> bool {
        self.known_kind().is_some()
    }

    /// Display name for the row: the core label for known kinds,
    /// otherwise the raw kind string.
    pub fn name(&self) -> String {
        effect_kind_label(&self.kind)
    }

    /// Alias for [`Self::name`].
    pub fn display_name(&self) -> String {
        self.name()
    }

    /// Whether this slot is bypassed. Always `!enabled` — the two
    /// are the same toggle seen from opposite sides.
    pub fn is_bypassed(&self) -> bool {
        !self.enabled
    }

    /// Alias for [`Self::is_bypassed`].
    pub fn bypassed(&self) -> bool {
        self.is_bypassed()
    }

    /// Set the enabled toggle (the model's `bypassed` becomes its
    /// negation on conversion).
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Set bypass state; exactly [`Self::set_enabled`] with the
    /// argument negated.
    pub fn set_bypassed(&mut self, bypassed: bool) {
        self.enabled = !bypassed;
    }

    /// Flip the enabled/bypass toggle.
    pub fn toggle_enabled(&mut self) {
        self.enabled = !self.enabled;
    }

    /// Flip the bypass toggle — the same flip as
    /// [`Self::toggle_enabled`], named for the bypass control.
    pub fn toggle_bypass(&mut self) {
        self.toggle_enabled();
    }

    // --- param accessors (spec-driven panel editors, T2921) ----------------
    //
    // Reads sanitize on the fly (the `rack_param_f64` clamp/fallback
    // core, plus discrete rounding); writes store only the sanitized
    // value ([`RackParamSpec::sanitize`]). Neither touches any other
    // param, the enabled toggle, or unknown entries in `params`.

    /// The numeric spec for param `key` on this effect's kind, or
    /// `None` for unknown kinds / keys / string params. Pure.
    pub fn param_spec(&self, key: &str) -> Option<&'static RackParamSpec> {
        self.known_kind()
            .and_then(|kind| rack_effect_param_spec(kind, key))
    }

    /// Sanitized numeric value of `spec`'s param: a stored bool
    /// counts as 1/0 (web repair/creative sanitizers), a stored
    /// finite number clamps into the spec range via
    /// `rack_param_f64`, discrete params round, and a missing /
    /// non-numeric / non-finite stored value falls back to the spec
    /// default — never writing anything back. Pure read.
    pub fn param_f64(&self, spec: &RackParamSpec) -> f64 {
        match self.params.get(spec.key) {
            Some(Value::Bool(on)) => spec.sanitize(if *on { 1.0 } else { 0.0 }),
            Some(_) => {
                let clamped = rack_param_f64(
                    &self.params,
                    spec.key,
                    spec.default,
                    spec.min,
                    spec.max,
                );
                // `rack_param_f64` already fell back to the default
                // for non-finite/non-numeric stores; discrete params
                // additionally round (web creative sanitize).
                if spec.is_discrete() {
                    clamped.round().clamp(spec.min, spec.max)
                } else {
                    clamped
                }
            }
            None => spec.sanitize(spec.default),
        }
    }

    /// Store `value` for `spec`'s param after
    /// [`RackParamSpec::sanitize`] (finite-or-default, clamped,
    /// discrete rounded). Whole numbers store as integers, matching
    /// the seeded defaults' shape. Returns the sanitized value
    /// stored, so callers/tests can compare without re-reading.
    pub fn set_param_f64(&mut self, spec: &RackParamSpec, value: f64) -> f64 {
        let sanitized = spec.sanitize(value);
        self.params
            .insert(spec.key.to_string(), rack_param_json_value(sanitized));
        sanitized
    }

    /// Checkbox state of a toggle param (`param_f64 != 0.0`).
    pub fn param_bool(&self, spec: &RackParamSpec) -> bool {
        self.param_f64(spec) != 0.0
    }

    /// Store a toggle param as 1 (on) / 0 (off), sanitized like
    /// [`Self::set_param_f64`]. Returns the stored value's bool.
    pub fn set_param_bool(&mut self, spec: &RackParamSpec, on: bool) -> bool {
        self.set_param_f64(spec, if on { 1.0 } else { 0.0 }) != 0.0
    }

    /// Combo-box index of a select param: the sanitized value
    /// rounded and clamped into `0..options.len()`
    /// (0 for a spec without options). Pure read.
    pub fn param_index(&self, spec: &RackParamSpec) -> usize {
        if spec.options.is_empty() {
            return 0;
        }
        (self.param_f64(spec).round() as usize).min(spec.options.len() - 1)
    }

    /// Store a select param by combo-box index (sanitized like
    /// [`Self::set_param_f64`]; an out-of-range index clamps).
    /// Returns the index actually stored.
    pub fn set_param_index(&mut self, spec: &RackParamSpec, index: usize) -> usize {
        self.set_param_f64(spec, index as f64);
        self.param_index(spec)
    }

    /// Raw stored string for `key` (empty when absent or not a
    /// string). This is the *draft* text for string params: the
    /// panel's text field writes it per keystroke via
    /// [`Self::set_param_text`], so an in-progress value such as
    /// `"track:"` round-trips while typing even though it is not yet
    /// a valid sidechain key (see [`Self::key_source`] for the
    /// sanitized read). Pure.
    pub fn param_text(&self, key: &str) -> String {
        self.params
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    /// Store draft text for a string param verbatim; empty text
    /// removes the entry (absent = the web default: unkeyed for
    /// `keySource`). Sanitized reads ([`Self::key_source`],
    /// [`Self::noise_focus`]) interpret the draft; committed writes
    /// that must satisfy the web rules up front use
    /// [`Self::set_key_source`] / [`Self::set_noise_focus`].
    pub fn set_param_text(&mut self, key: &str, text: &str) {
        if text.is_empty() {
            self.params.remove(key);
        } else {
            self.params
                .insert(key.to_string(), serde_json::json!(text));
        }
    }

    /// Sanitized noise-reduction focus: the stored string when it is
    /// one of [`NOISE_REDUCTION_FOCUS_OPTIONS`], else the web
    /// default `"balanced"` (web sanitize semantics). Pure read;
    /// never writes back.
    pub fn noise_focus(&self) -> &'static str {
        let stored = self.param_text(NOISE_REDUCTION_FOCUS_PARAM);
        NOISE_REDUCTION_FOCUS_OPTIONS
            .iter()
            .copied()
            .find(|option| *option == stored)
            .unwrap_or(NOISE_REDUCTION_FOCUS_DEFAULT)
    }

    /// Store a noise-reduction focus string, accepting only the
    /// web-valid options (anything else leaves `params` untouched).
    /// Returns whether the value was stored.
    pub fn set_noise_focus(&mut self, focus: &str) -> bool {
        if NOISE_REDUCTION_FOCUS_OPTIONS.contains(&focus) {
            self.set_param_text(NOISE_REDUCTION_FOCUS_PARAM, focus);
            true
        } else {
            false
        }
    }

    /// Sanitized compressor sidechain key: `Some(text)` only when
    /// the stored `keySource` draft is web-valid
    /// ([`is_valid_rack_key_source`]), else `None` (unkeyed — the
    /// web sanitizer drops an invalid/absent key). Pure read.
    pub fn key_source(&self) -> Option<String> {
        let stored = self.param_text(KEY_SOURCE_PARAM);
        if is_valid_rack_key_source(&stored) {
            Some(stored)
        } else {
            None
        }
    }

    /// Store a compressor sidechain key under the web sanitize
    /// rules (parseable `"track:<id>"` / `"bus:<id>"`, ≤160 chars):
    /// a valid key is stored, empty text removes the entry
    /// (unkeyed), and any other text is rejected leaving `params`
    /// untouched. Returns whether the write was accepted. (The
    /// panel text field writes per-keystroke drafts through
    /// [`Self::set_param_text`] instead, and [`Self::key_source`]
    /// applies this same validation on read.)
    pub fn set_key_source(&mut self, text: &str) -> bool {
        if text.is_empty() {
            self.params.remove(KEY_SOURCE_PARAM);
            true
        } else if is_valid_rack_key_source(text) {
            self.set_param_text(KEY_SOURCE_PARAM, text);
            true
        } else {
            false
        }
    }
}

impl From<&model::AudioRackEffect> for AudioRackEffectView {
    fn from(effect: &model::AudioRackEffect) -> Self {
        Self::from_model(effect)
    }
}

impl From<model::AudioRackEffect> for AudioRackEffectView {
    fn from(effect: model::AudioRackEffect) -> Self {
        Self::from_model(&effect)
    }
}

impl From<&AudioRackEffectView> for model::AudioRackEffect {
    /// Same fresh-effect semantics as [`AudioRackEffectView::to_model`].
    fn from(view: &AudioRackEffectView) -> Self {
        view.to_model()
    }
}

impl From<AudioRackEffectView> for model::AudioRackEffect {
    /// Same fresh-effect semantics as [`AudioRackEffectView::to_model`].
    fn from(view: AudioRackEffectView) -> Self {
        view.to_model()
    }
}

/// Views for a slice of persistence-model effects, in slice order. Pure.
pub fn effect_views_from_model(
    effects: &[model::AudioRackEffect],
) -> Vec<AudioRackEffectView> {
    effects.iter().map(AudioRackEffectView::from_model).collect()
}

/// Deterministic slot id for a newly added effect: `"rackfx-<kind>-<n>"`
/// with the smallest `n >= 1` not already used by a current slot (ids
/// are unique among current effects; a removed slot's number can be
/// reused by a later addition). Pure.
pub fn unique_effect_id(kind_wire: &str, existing: &[AudioRackEffectView]) -> String {
    let mut n = 1usize;
    loop {
        let candidate = format!("rackfx-{kind_wire}-{n}");
        if !existing.iter().any(|effect| effect.id == candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Web per-kind parameter defaults seeded when an effect is added,
/// mirroring core's `defaultRackEffectParams` /
/// `defaultRepairParams` / `defaultCreativeParams`: the spec
/// `default` of every documented param for `kind` (built-ins in
/// `track-audio-rack.ts` `AUDIO_RACK_EFFECT_DEFINITIONS`, repair in
/// `audio/repair/repair-definitions.ts`, creative in
/// `audio/creative/creative-fx-definitions.ts`; T2887 audit parity
/// table). Every one of the 22 known kinds has documented
/// defaults, so no kind returns an empty map.
///
/// Two string params are the exceptions to "every param seeded",
/// exactly as on the web: `noiseReduction.focus` *is* seeded
/// (`"balanced"`, web's `defaultRackEffectParams` addition), while
/// compressor `keySource` has no web default and is deliberately
/// omitted — absent means unkeyed (see the builder's sidechain
/// skip). Numeric toggle/select params seed as numbers (`0`/`1`,
/// mode indices), matching the web specs. Pure: a fresh map each
/// call.
pub fn default_rack_effect_params(
    kind: AudioRackEffectKind,
) -> BTreeMap<String, Value> {
    use serde_json::json;
    match kind {
        AudioRackEffectKind::Gain => {
            BTreeMap::from([("gainDb".to_string(), json!(0))])
        }
        AudioRackEffectKind::Eq => BTreeMap::from([
            ("lowGain".to_string(), json!(0)),
            ("midGain".to_string(), json!(0)),
            ("midFreq".to_string(), json!(1000)),
            ("midQ".to_string(), json!(1)),
            ("highGain".to_string(), json!(0)),
        ]),
        AudioRackEffectKind::Compressor => BTreeMap::from([
            ("threshold".to_string(), json!(-24)),
            ("ratio".to_string(), json!(4)),
            ("attack".to_string(), json!(0.003)),
            ("release".to_string(), json!(0.25)),
            ("knee".to_string(), json!(30)),
            ("makeupGain".to_string(), json!(0)),
            ("keyHpf".to_string(), json!(20)),
            // No `keySource`: web gives it no default; absent = unkeyed.
        ]),
        AudioRackEffectKind::Limiter => BTreeMap::from([
            ("ceiling".to_string(), json!(-1)),
            ("release".to_string(), json!(0.1)),
        ]),
        AudioRackEffectKind::Reverb => BTreeMap::from([
            ("roomSize".to_string(), json!(0.5)),
            ("damping".to_string(), json!(0.5)),
            ("wetLevel".to_string(), json!(0.3)),
            ("dryLevel".to_string(), json!(1)),
        ]),
        AudioRackEffectKind::Delay => BTreeMap::from([
            ("time".to_string(), json!(0.3)),
            ("feedback".to_string(), json!(0.3)),
            ("wetLevel".to_string(), json!(0.3)),
        ]),
        AudioRackEffectKind::NoiseReduction => BTreeMap::from([
            ("threshold".to_string(), json!(-40)),
            ("reduction".to_string(), json!(0.5)),
            ("attack".to_string(), json!(10)),
            ("release".to_string(), json!(100)),
            ("focus".to_string(), json!("balanced")),
        ]),
        AudioRackEffectKind::DeHum => BTreeMap::from([
            ("frequency".to_string(), json!(60)),
            ("harmonics".to_string(), json!(4)),
            ("q".to_string(), json!(30)),
            ("depth".to_string(), json!(1)),
        ]),
        AudioRackEffectKind::DeClick => BTreeMap::from([
            ("sensitivity".to_string(), json!(0.5)),
            ("maxWidth".to_string(), json!(24)),
        ]),
        AudioRackEffectKind::DeClip => BTreeMap::from([
            ("threshold".to_string(), json!(-0.5)),
            ("maxRun".to_string(), json!(64)),
        ]),
        AudioRackEffectKind::DeEss => BTreeMap::from([
            ("frequency".to_string(), json!(6500)),
            ("bandwidthQ".to_string(), json!(1.5)),
            ("threshold".to_string(), json!(-30)),
            ("ratio".to_string(), json!(6)),
            ("attack".to_string(), json!(0.001)),
            ("release".to_string(), json!(0.05)),
            ("listen".to_string(), json!(0)),
        ]),
        AudioRackEffectKind::DeReverb => BTreeMap::from([
            ("amount".to_string(), json!(0.6)),
            ("rt60".to_string(), json!(0.8)),
            ("floor".to_string(), json!(-18)),
        ]),
        AudioRackEffectKind::Gate => BTreeMap::from([
            ("threshold".to_string(), json!(-50)),
            ("range".to_string(), json!(-30)),
            ("attack".to_string(), json!(0.002)),
            ("hold".to_string(), json!(0.05)),
            ("release".to_string(), json!(0.15)),
        ]),
        AudioRackEffectKind::BrickwallLimiter => BTreeMap::from([
            ("ceiling".to_string(), json!(-1)),
            ("release".to_string(), json!(0.1)),
        ]),
        AudioRackEffectKind::LowPass => BTreeMap::from([
            ("frequency".to_string(), json!(12000)),
            ("slope".to_string(), json!(12)),
        ]),
        AudioRackEffectKind::Chorus => BTreeMap::from([
            ("rate".to_string(), json!(0.8)),
            ("depth".to_string(), json!(0.5)),
            ("delay".to_string(), json!(12)),
            ("feedback".to_string(), json!(0)),
            ("spread".to_string(), json!(0.5)),
            ("mix".to_string(), json!(0.5)),
        ]),
        AudioRackEffectKind::Flanger => BTreeMap::from([
            ("rate".to_string(), json!(0.25)),
            ("depth".to_string(), json!(0.7)),
            ("delay".to_string(), json!(2)),
            ("feedback".to_string(), json!(0.5)),
            ("spread".to_string(), json!(0.25)),
            ("mix".to_string(), json!(0.5)),
        ]),
        AudioRackEffectKind::Phaser => BTreeMap::from([
            ("rate".to_string(), json!(0.5)),
            ("depth".to_string(), json!(0.8)),
            ("frequency".to_string(), json!(800)),
            ("feedback".to_string(), json!(0.4)),
            ("stages".to_string(), json!(4)),
            ("mix".to_string(), json!(0.5)),
        ]),
        AudioRackEffectKind::Distortion => BTreeMap::from([
            ("mode".to_string(), json!(0)),
            ("drive".to_string(), json!(12)),
            ("tone".to_string(), json!(12000)),
            ("level".to_string(), json!(-6)),
            ("mix".to_string(), json!(1)),
        ]),
        AudioRackEffectKind::StereoWidth => BTreeMap::from([
            ("width".to_string(), json!(1)),
            ("midGain".to_string(), json!(0)),
        ]),
        AudioRackEffectKind::InvertPolarity => BTreeMap::from([
            ("left".to_string(), json!(1)),
            ("right".to_string(), json!(1)),
        ]),
        AudioRackEffectKind::ChannelMap => {
            BTreeMap::from([("mode".to_string(), json!(0))])
        }
    }
}

/// Compressor sidechain-key string param (`KEY_SOURCE_PARAM` in web
/// `sidechain.ts`): `"track:<id>"` / `"bus:<id>"`, absent = unkeyed.
pub const KEY_SOURCE_PARAM: &str = "keySource";

/// Compressor key-detection high-pass param (`KEY_HPF_PARAM` in web
/// `sidechain.ts`); the numeric spec lives in the compressor table.
pub const KEY_HPF_PARAM: &str = "keyHpf";

/// Noise-reduction focus string param (web `defaultRackEffectParams`
/// seeds `"balanced"`; validated against
/// [`NOISE_REDUCTION_FOCUS_OPTIONS`] by the web sanitizer).
pub const NOISE_REDUCTION_FOCUS_PARAM: &str = "focus";

/// Valid `noiseReduction.focus` strings, in web `NOISE_FOCUS` order
/// (`track-audio-rack.ts`).
pub const NOISE_REDUCTION_FOCUS_OPTIONS: [&str; 7] = [
    "balanced", "speech", "whiteNoise", "music", "heavy", "wind", "hum",
];

/// Default `noiseReduction.focus` (web-seeded, see
/// [`default_rack_effect_params`]).
pub const NOISE_REDUCTION_FOCUS_DEFAULT: &str = "balanced";

/// Distortion `mode` labels (`DISTORTION_MODES` in web
/// `creative-fx-definitions.ts`); the param value is the index.
pub const DISTORTION_MODES: [&str; 3] = ["Soft", "Hard", "Tube"];

/// Channel-map `mode` labels (`CHANNEL_MAP_MODES` in web
/// `creative-fx-definitions.ts`); the param value is the index.
pub const CHANNEL_MAP_MODES: [&str; 5] = [
    "Normal", "Swap L / R", "Mono (L + R)", "Left to both", "Right to both",
];

/// One web rack param spec, unified over core's `RackParamSpec`
/// (`track-audio-rack.ts`), `RepairParamSpec`
/// (`audio/repair/repair-definitions.ts`) and `CreativeParamSpec`
/// (`audio/creative/creative-fx-definitions.ts`): same field set
/// (`key`, `label`, `min`, `max`, `step`, `default`, `unit`, plus
/// the optional `toggle` switch rendering and `options` select
/// rendering). Repair specs have no `options`; built-in specs have
/// neither toggle nor options in the web tables.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RackParamSpec {
    /// Stored param key (`params` map key), e.g. `"gainDb"`.
    pub key: &'static str,
    /// Display label from the web spec, e.g. `"Mid frequency"`.
    pub label: &'static str,
    /// Inclusive minimum (web sanitize clamps into `min..=max`).
    pub min: f64,
    /// Inclusive maximum.
    pub max: f64,
    /// Editor step (the `DragValue` speed for slider params).
    pub step: f64,
    /// Web spec default; also the fallback for a missing,
    /// non-numeric or non-finite stored value.
    pub default: f64,
    /// Unit suffix from the web spec (`"dB"`, `"Hz"`, `"s"`, ...;
    /// empty when the spec has none).
    pub unit: &'static str,
    /// Rendered as an on/off checkbox over the 0/1 value.
    pub toggle: bool,
    /// Index-into-labels select options; empty for non-select params.
    pub options: &'static [&'static str],
}

impl RackParamSpec {
    /// Plain slider/number spec (the web `p(...)` helper's shape).
    pub const fn new(
        key: &'static str,
        label: &'static str,
        min: f64,
        max: f64,
        step: f64,
        default: f64,
        unit: &'static str,
    ) -> Self {
        Self {
            key,
            label,
            min,
            max,
            step,
            default,
            unit,
            toggle: false,
            options: &[],
        }
    }

    /// Checkbox spec: value is 0/1 (step 1, `min..=max` is `0..=1`).
    pub const fn new_toggle(
        key: &'static str,
        label: &'static str,
        min: f64,
        max: f64,
        step: f64,
        default: f64,
        unit: &'static str,
    ) -> Self {
        Self {
            key,
            label,
            min,
            max,
            step,
            default,
            unit,
            toggle: true,
            options: &[],
        }
    }

    /// Combo-box spec: value is an index into `options` (labels are
    /// the web `options` / mode-name lists).
    pub const fn new_options(
        key: &'static str,
        label: &'static str,
        min: f64,
        max: f64,
        step: f64,
        default: f64,
        unit: &'static str,
        options: &'static [&'static str],
    ) -> Self {
        Self {
            key,
            label,
            min,
            max,
            step,
            default,
            unit,
            toggle: false,
            options,
        }
    }

    /// Whether this spec renders as a combo box (non-empty `options`).
    pub fn is_select(self) -> bool {
        !self.options.is_empty()
    }

    /// Whether this param is discrete (never smoothed / always
    /// rounded on write): a toggle, a select, or phaser `stages` —
    /// web `isDiscreteCreativeParam`, applied uniformly here.
    pub fn is_discrete(self) -> bool {
        self.toggle || self.is_select() || self.key == "stages"
    }

    /// Web-sanitize one value for this spec: a non-finite value
    /// falls back to `default` (the web sanitizers start from the
    /// defaults and only accept finite numbers), finite values clamp
    /// into `min..=max`, and discrete params round to a whole number
    /// (then clamp again). Pure.
    pub fn sanitize(self, value: f64) -> f64 {
        let clamped = if value.is_finite() {
            value.clamp(self.min, self.max)
        } else {
            self.default.clamp(self.min, self.max)
        };
        if self.is_discrete() {
            clamped.round().clamp(self.min, self.max)
        } else {
            clamped
        }
    }
}

const GAIN_PARAMS: &[RackParamSpec] = &[RackParamSpec::new(
    "gainDb", "Gain", -24.0, 24.0, 0.1, 0.0, "dB",
)];
const EQ_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("lowGain", "Low (120 Hz)", -24.0, 24.0, 0.1, 0.0, "dB"),
    RackParamSpec::new("midGain", "Mid", -24.0, 24.0, 0.1, 0.0, "dB"),
    RackParamSpec::new("midFreq", "Mid frequency", 200.0, 8000.0, 10.0, 1000.0, "Hz"),
    RackParamSpec::new("midQ", "Mid Q", 0.1, 10.0, 0.05, 1.0, ""),
    RackParamSpec::new("highGain", "High (6 kHz)", -24.0, 24.0, 0.1, 0.0, "dB"),
];
const COMPRESSOR_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("threshold", "Threshold", -60.0, 0.0, 0.5, -24.0, "dB"),
    RackParamSpec::new("ratio", "Ratio", 1.0, 20.0, 0.1, 4.0, ":1"),
    RackParamSpec::new("attack", "Attack", 0.001, 1.0, 0.001, 0.003, "s"),
    RackParamSpec::new("release", "Release", 0.01, 3.0, 0.01, 0.25, "s"),
    RackParamSpec::new("knee", "Knee", 0.0, 40.0, 0.5, 30.0, "dB"),
    RackParamSpec::new("makeupGain", "Makeup gain", 0.0, 24.0, 0.1, 0.0, "dB"),
    RackParamSpec::new(KEY_HPF_PARAM, "Key high-pass", 20.0, 2000.0, 10.0, 20.0, "Hz"),
];
const LIMITER_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("ceiling", "Ceiling", -24.0, 0.0, 0.1, -1.0, "dB"),
    RackParamSpec::new("release", "Release", 0.01, 1.0, 0.01, 0.1, "s"),
];
const REVERB_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("roomSize", "Room size", 0.0, 1.0, 0.01, 0.5, ""),
    RackParamSpec::new("damping", "Damping", 0.0, 1.0, 0.01, 0.5, ""),
    RackParamSpec::new("wetLevel", "Wet", 0.0, 1.0, 0.01, 0.3, ""),
    RackParamSpec::new("dryLevel", "Dry", 0.0, 1.0, 0.01, 1.0, ""),
];
const DELAY_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("time", "Time", 0.0, 2.0, 0.01, 0.3, "s"),
    RackParamSpec::new("feedback", "Feedback", 0.0, 0.95, 0.01, 0.3, ""),
    RackParamSpec::new("wetLevel", "Wet", 0.0, 1.0, 0.01, 0.3, ""),
];
const NOISE_REDUCTION_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("threshold", "Threshold", -60.0, 0.0, 0.5, -40.0, "dB"),
    RackParamSpec::new("reduction", "Reduction", 0.0, 1.0, 0.01, 0.5, ""),
    RackParamSpec::new("attack", "Attack", 0.0, 100.0, 1.0, 10.0, "ms"),
    RackParamSpec::new("release", "Release", 0.0, 500.0, 5.0, 100.0, "ms"),
];
const DE_HUM_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("frequency", "Hum frequency", 40.0, 70.0, 0.1, 60.0, "Hz"),
    RackParamSpec::new("harmonics", "Harmonics", 1.0, 8.0, 1.0, 4.0, ""),
    RackParamSpec::new("q", "Notch Q", 5.0, 100.0, 1.0, 30.0, ""),
    RackParamSpec::new("depth", "Depth", 0.0, 1.0, 0.01, 1.0, ""),
];
const DE_CLICK_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("sensitivity", "Sensitivity", 0.0, 1.0, 0.01, 0.5, ""),
    RackParamSpec::new("maxWidth", "Max click width", 2.0, 48.0, 1.0, 24.0, "smp"),
];
const DE_CLIP_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("threshold", "Clip level", -24.0, 0.0, 0.1, -0.5, "dBFS"),
    RackParamSpec::new("maxRun", "Max clipped run", 4.0, 120.0, 1.0, 64.0, "smp"),
];
const DE_ESS_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("frequency", "Center", 2500.0, 12000.0, 50.0, 6500.0, "Hz"),
    RackParamSpec::new("bandwidthQ", "Band Q", 0.3, 6.0, 0.1, 1.5, ""),
    RackParamSpec::new("threshold", "Threshold", -60.0, 0.0, 0.5, -30.0, "dB"),
    RackParamSpec::new("ratio", "Ratio", 1.0, 20.0, 0.1, 6.0, ":1"),
    RackParamSpec::new("attack", "Attack", 0.0002, 0.05, 0.0002, 0.001, "s"),
    RackParamSpec::new("release", "Release", 0.005, 0.5, 0.005, 0.05, "s"),
    RackParamSpec::new_toggle("listen", "Listen to band", 0.0, 1.0, 1.0, 0.0, ""),
];
const DE_REVERB_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("amount", "Amount", 0.0, 1.0, 0.01, 0.6, ""),
    RackParamSpec::new("rt60", "Room decay (RT60)", 0.1, 3.0, 0.05, 0.8, "s"),
    RackParamSpec::new("floor", "Max reduction", -40.0, 0.0, 1.0, -18.0, "dB"),
];
const GATE_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("threshold", "Threshold", -80.0, 0.0, 0.5, -50.0, "dB"),
    RackParamSpec::new("range", "Range", -80.0, 0.0, 1.0, -30.0, "dB"),
    RackParamSpec::new("attack", "Attack", 0.0002, 0.2, 0.0002, 0.002, "s"),
    RackParamSpec::new("hold", "Hold", 0.0, 1.0, 0.005, 0.05, "s"),
    RackParamSpec::new("release", "Release", 0.01, 2.0, 0.01, 0.15, "s"),
];
const BRICKWALL_LIMITER_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("ceiling", "Ceiling", -24.0, 0.0, 0.1, -1.0, "dBTP"),
    RackParamSpec::new("release", "Release", 0.01, 1.0, 0.01, 0.1, "s"),
];
const LOW_PASS_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("frequency", "Cutoff", 100.0, 20000.0, 10.0, 12000.0, "Hz"),
    RackParamSpec::new("slope", "Slope", 12.0, 48.0, 12.0, 12.0, "dB/oct"),
];
const CHORUS_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("rate", "Rate", 0.05, 10.0, 0.01, 0.8, "Hz"),
    RackParamSpec::new("depth", "Depth", 0.0, 1.0, 0.01, 0.5, ""),
    RackParamSpec::new("delay", "Delay", 0.1, 30.0, 0.1, 12.0, "ms"),
    RackParamSpec::new("feedback", "Feedback", -0.9, 0.9, 0.01, 0.0, ""),
    RackParamSpec::new("spread", "Stereo spread", 0.0, 1.0, 0.01, 0.5, ""),
    RackParamSpec::new("mix", "Mix", 0.0, 1.0, 0.01, 0.5, ""),
];
const FLANGER_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("rate", "Rate", 0.05, 10.0, 0.01, 0.25, "Hz"),
    RackParamSpec::new("depth", "Depth", 0.0, 1.0, 0.01, 0.7, ""),
    RackParamSpec::new("delay", "Delay", 0.1, 30.0, 0.1, 2.0, "ms"),
    RackParamSpec::new("feedback", "Feedback", -0.9, 0.9, 0.01, 0.5, ""),
    RackParamSpec::new("spread", "Stereo spread", 0.0, 1.0, 0.01, 0.25, ""),
    RackParamSpec::new("mix", "Mix", 0.0, 1.0, 0.01, 0.5, ""),
];
const PHASER_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("rate", "Rate", 0.05, 10.0, 0.01, 0.5, "Hz"),
    RackParamSpec::new("depth", "Depth", 0.0, 1.0, 0.01, 0.8, ""),
    RackParamSpec::new("frequency", "Centre", 100.0, 4000.0, 10.0, 800.0, "Hz"),
    RackParamSpec::new("feedback", "Feedback", -0.9, 0.9, 0.01, 0.4, ""),
    RackParamSpec::new("stages", "Stages", 2.0, 12.0, 2.0, 4.0, ""),
    RackParamSpec::new("mix", "Mix", 0.0, 1.0, 0.01, 0.5, ""),
];
const DISTORTION_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new_options("mode", "Mode", 0.0, 2.0, 1.0, 0.0, "", &DISTORTION_MODES),
    RackParamSpec::new("drive", "Drive", 0.0, 40.0, 0.5, 12.0, "dB"),
    RackParamSpec::new("tone", "Tone", 500.0, 20000.0, 10.0, 12000.0, "Hz"),
    RackParamSpec::new("level", "Output", -24.0, 12.0, 0.5, -6.0, "dB"),
    RackParamSpec::new("mix", "Mix", 0.0, 1.0, 0.01, 1.0, ""),
];
const STEREO_WIDTH_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new("width", "Width", 0.0, 2.0, 0.01, 1.0, ""),
    RackParamSpec::new("midGain", "Mid level", -12.0, 12.0, 0.1, 0.0, "dB"),
];
const INVERT_POLARITY_PARAMS: &[RackParamSpec] = &[
    RackParamSpec::new_toggle("left", "Left", 0.0, 1.0, 1.0, 1.0, ""),
    RackParamSpec::new_toggle("right", "Right", 0.0, 1.0, 1.0, 1.0, ""),
];
const CHANNEL_MAP_PARAMS: &[RackParamSpec] = &[RackParamSpec::new_options(
    "mode", "Mode", 0.0, 4.0, 1.0, 0.0, "", &CHANNEL_MAP_MODES,
)];

/// The numeric param spec table for `kind`, in web definition order:
/// the single source for the panel's param editors (and the
/// 81 audited web specs: 26 built-in incl. `keyHpf`, 27 repair, 28
/// creative). The two string params are not numeric specs and are
/// edited separately: `noiseReduction.focus` (combo over
/// [`NOISE_REDUCTION_FOCUS_OPTIONS`]) and compressor `keySource`
/// (text field). Pure: returns the table's static slice.
pub fn rack_effect_param_specs(kind: AudioRackEffectKind) -> &'static [RackParamSpec] {
    match kind {
        AudioRackEffectKind::Gain => GAIN_PARAMS,
        AudioRackEffectKind::Eq => EQ_PARAMS,
        AudioRackEffectKind::Compressor => COMPRESSOR_PARAMS,
        AudioRackEffectKind::Limiter => LIMITER_PARAMS,
        AudioRackEffectKind::Reverb => REVERB_PARAMS,
        AudioRackEffectKind::Delay => DELAY_PARAMS,
        AudioRackEffectKind::NoiseReduction => NOISE_REDUCTION_PARAMS,
        AudioRackEffectKind::DeHum => DE_HUM_PARAMS,
        AudioRackEffectKind::DeClick => DE_CLICK_PARAMS,
        AudioRackEffectKind::DeClip => DE_CLIP_PARAMS,
        AudioRackEffectKind::DeEss => DE_ESS_PARAMS,
        AudioRackEffectKind::DeReverb => DE_REVERB_PARAMS,
        AudioRackEffectKind::Gate => GATE_PARAMS,
        AudioRackEffectKind::BrickwallLimiter => BRICKWALL_LIMITER_PARAMS,
        AudioRackEffectKind::LowPass => LOW_PASS_PARAMS,
        AudioRackEffectKind::Chorus => CHORUS_PARAMS,
        AudioRackEffectKind::Flanger => FLANGER_PARAMS,
        AudioRackEffectKind::Phaser => PHASER_PARAMS,
        AudioRackEffectKind::Distortion => DISTORTION_PARAMS,
        AudioRackEffectKind::StereoWidth => STEREO_WIDTH_PARAMS,
        AudioRackEffectKind::InvertPolarity => INVERT_POLARITY_PARAMS,
        AudioRackEffectKind::ChannelMap => CHANNEL_MAP_PARAMS,
    }
}

/// Spec table for a raw wire kind string; empty for unknown kinds
/// (no invented controls; their params pass through verbatim).
pub fn rack_param_specs_for_wire(kind_wire: &str) -> &'static [RackParamSpec] {
    match AudioRackEffectKind::from_wire_str(kind_wire) {
        Some(kind) => rack_effect_param_specs(kind),
        None => &[],
    }
}

/// The spec for param `key` on `kind`, or `None` when the kind has
/// no such numeric spec (unknown kind, unknown key, or a string
/// param such as `focus` / `keySource`). Pure.
pub fn rack_effect_param_spec(
    kind: AudioRackEffectKind,
    key: &str,
) -> Option<&'static RackParamSpec> {
    rack_effect_param_specs(kind).iter().find(|spec| spec.key == key)
}

/// Total numeric spec count across all known kinds (the T2887
/// audit's 81 web param specs). Pure.
pub fn rack_param_spec_count() -> usize {
    AudioRackEffectKind::ALL
        .iter()
        .map(|kind| rack_effect_param_specs(*kind).len())
        .sum()
}

// ---------------------------------------------------------------------------
// Factory per-effect presets (repair kinds; web parity, T3042)
// ---------------------------------------------------------------------------

/// The 8 repair kinds, in web `REPAIR_EFFECT_DEFINITIONS` order.
/// These are the only kinds with factory presets (built-in and
/// creative kinds have none — web `RackEffectDefinition` /
/// `CreativeFxDefinition` carry no `presets` field). Pure data.
pub const REPAIR_EFFECT_KINDS: [AudioRackEffectKind; 8] = [
    AudioRackEffectKind::DeHum,
    AudioRackEffectKind::DeClick,
    AudioRackEffectKind::DeClip,
    AudioRackEffectKind::DeEss,
    AudioRackEffectKind::DeReverb,
    AudioRackEffectKind::Gate,
    AudioRackEffectKind::BrickwallLimiter,
    AudioRackEffectKind::LowPass,
];

/// Whether `kind` is one of the 8 repair kinds (the kinds with
/// factory presets). Pure.
pub fn is_repair_effect_kind(kind: AudioRackEffectKind) -> bool {
    REPAIR_EFFECT_KINDS.contains(&kind)
}

/// One factory preset for a repair kind, mirroring web's
/// `RepairPreset { id, label, params }`
/// (`repair-definitions.ts:17-21`): `params` holds only the keys the
/// preset sets — applying it is a partial merge over the current
/// params, never a reset to the kind's defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RackRepairPreset {
    /// Web preset id, e.g. `"hum60"`, `"female"`, `"telephone"`.
    pub id: &'static str,
    /// Display label from the web table, e.g. `"60 Hz mains (US)"`.
    pub label: &'static str,
    /// Partial param map `(key, value)` in web table order; every
    /// key is a numeric spec of the preset's kind.
    pub params: &'static [(&'static str, f64)],
}

// Transcribed verbatim from `REPAIR_EFFECT_DEFINITIONS`
// (`packages/core/src/audio/repair/repair-definitions.ts:58-166`):
// deHum 4, deClick 3, deClip 2, deEss 4, deReverb 3, gate 2,
// brickwallLimiter 3, lowPass 3 — 24 presets total. Factory data
// is code, exactly as on the web: no file, no Settings, no project
// field.
const DE_HUM_PRESETS: &[RackRepairPreset] = &[
    RackRepairPreset {
        id: "hum60",
        label: "60 Hz mains (US)",
        params: &[("frequency", 60.0), ("harmonics", 4.0), ("q", 30.0), ("depth", 1.0)],
    },
    RackRepairPreset {
        id: "hum50",
        label: "50 Hz mains (EU)",
        params: &[("frequency", 50.0), ("harmonics", 4.0), ("q", 30.0), ("depth", 1.0)],
    },
    RackRepairPreset {
        id: "hum60w",
        label: "60 Hz, gentle",
        params: &[("frequency", 60.0), ("harmonics", 3.0), ("q", 12.0), ("depth", 0.8)],
    },
    RackRepairPreset {
        id: "hum50w",
        label: "50 Hz, gentle",
        params: &[("frequency", 50.0), ("harmonics", 3.0), ("q", 12.0), ("depth", 0.8)],
    },
];
const DE_CLICK_PRESETS: &[RackRepairPreset] = &[
    RackRepairPreset {
        id: "light",
        label: "Light (mouth clicks)",
        params: &[("sensitivity", 0.4), ("maxWidth", 12.0)],
    },
    RackRepairPreset {
        id: "standard",
        label: "Standard",
        params: &[("sensitivity", 0.5), ("maxWidth", 24.0)],
    },
    RackRepairPreset {
        id: "heavy",
        label: "Heavy (vinyl / crackle)",
        params: &[("sensitivity", 0.8), ("maxWidth", 32.0)],
    },
];
const DE_CLIP_PRESETS: &[RackRepairPreset] = &[
    RackRepairPreset {
        id: "digital",
        label: "Digital clipping (0 dBFS)",
        params: &[("threshold", -0.3), ("maxRun", 64.0)],
    },
    RackRepairPreset {
        id: "soft",
        label: "Soft-limited peaks",
        params: &[("threshold", -3.0), ("maxRun", 48.0)],
    },
];
const DE_ESS_PRESETS: &[RackRepairPreset] = &[
    RackRepairPreset {
        id: "female",
        label: "Female voice",
        params: &[
            ("frequency", 7500.0),
            ("bandwidthQ", 1.5),
            ("threshold", -30.0),
            ("ratio", 6.0),
        ],
    },
    RackRepairPreset {
        id: "male",
        label: "Male voice",
        params: &[
            ("frequency", 5500.0),
            ("bandwidthQ", 1.5),
            ("threshold", -30.0),
            ("ratio", 6.0),
        ],
    },
    RackRepairPreset {
        id: "gentle",
        label: "Gentle",
        params: &[
            ("frequency", 6500.0),
            ("bandwidthQ", 1.2),
            ("threshold", -26.0),
            ("ratio", 3.0),
        ],
    },
    RackRepairPreset {
        id: "heavy",
        label: "Heavy",
        params: &[
            ("frequency", 6500.0),
            ("bandwidthQ", 1.5),
            ("threshold", -36.0),
            ("ratio", 12.0),
        ],
    },
];
const DE_REVERB_PRESETS: &[RackRepairPreset] = &[
    RackRepairPreset {
        id: "light",
        label: "Light",
        params: &[("amount", 0.35), ("rt60", 0.6), ("floor", -12.0)],
    },
    RackRepairPreset {
        id: "medium",
        label: "Medium",
        params: &[("amount", 0.6), ("rt60", 0.8), ("floor", -18.0)],
    },
    RackRepairPreset {
        id: "strong",
        label: "Strong (large room)",
        params: &[("amount", 0.85), ("rt60", 1.4), ("floor", -24.0)],
    },
];
const GATE_PRESETS: &[RackRepairPreset] = &[
    RackRepairPreset {
        id: "dialogue",
        label: "Dialogue",
        params: &[
            ("threshold", -48.0),
            ("range", -24.0),
            ("attack", 0.002),
            ("hold", 0.08),
            ("release", 0.2),
        ],
    },
    RackRepairPreset {
        id: "tight",
        label: "Tight",
        params: &[
            ("threshold", -40.0),
            ("range", -45.0),
            ("attack", 0.001),
            ("hold", 0.03),
            ("release", 0.08),
        ],
    },
];
const BRICKWALL_LIMITER_PRESETS: &[RackRepairPreset] = &[
    RackRepairPreset {
        id: "broadcast",
        label: "Broadcast (-2 dBTP)",
        params: &[("ceiling", -2.0), ("release", 0.15)],
    },
    RackRepairPreset {
        id: "streaming",
        label: "Streaming (-1 dBTP)",
        params: &[("ceiling", -1.0), ("release", 0.1)],
    },
    RackRepairPreset {
        id: "sfx",
        label: "SFX safety (-3 dBTP)",
        params: &[("ceiling", -3.0), ("release", 0.1)],
    },
];
const LOW_PASS_PRESETS: &[RackRepairPreset] = &[
    RackRepairPreset {
        id: "ambience",
        label: "Soften ambience (9 kHz)",
        params: &[("frequency", 9000.0), ("slope", 12.0)],
    },
    RackRepairPreset {
        id: "telephone",
        label: "Telephone (3.4 kHz)",
        params: &[("frequency", 3400.0), ("slope", 24.0)],
    },
    RackRepairPreset {
        id: "muffled",
        label: "Muffled (1.2 kHz)",
        params: &[("frequency", 1200.0), ("slope", 24.0)],
    },
];

/// Factory presets for `kind`, in web table order: the 2–4 static
/// presets of each repair kind (24 total), empty for the other 14
/// kinds (built-in and creative kinds have no presets on the web
/// either). Pure: returns the table's static slice.
pub fn rack_repair_presets(kind: AudioRackEffectKind) -> &'static [RackRepairPreset] {
    match kind {
        AudioRackEffectKind::DeHum => DE_HUM_PRESETS,
        AudioRackEffectKind::DeClick => DE_CLICK_PRESETS,
        AudioRackEffectKind::DeClip => DE_CLIP_PRESETS,
        AudioRackEffectKind::DeEss => DE_ESS_PRESETS,
        AudioRackEffectKind::DeReverb => DE_REVERB_PRESETS,
        AudioRackEffectKind::Gate => GATE_PRESETS,
        AudioRackEffectKind::BrickwallLimiter => BRICKWALL_LIMITER_PRESETS,
        AudioRackEffectKind::LowPass => LOW_PASS_PRESETS,
        _ => &[],
    }
}

/// Factory presets for a raw wire kind string; empty for unknown
/// kinds and for known non-repair kinds. Pure.
pub fn rack_repair_presets_for_wire(kind_wire: &str) -> &'static [RackRepairPreset] {
    match AudioRackEffectKind::from_wire_str(kind_wire) {
        Some(kind) => rack_repair_presets(kind),
        None => &[],
    }
}

/// Total factory preset count across the 8 repair kinds (24, the
/// web tables' total). Pure.
pub fn rack_repair_preset_count() -> usize {
    REPAIR_EFFECT_KINDS
        .iter()
        .map(|kind| rack_repair_presets(*kind).len())
        .sum()
}

impl AudioRackEffectView {
    /// This slot's factory presets: its kind's
    /// [`rack_repair_presets`] table, empty for non-repair and
    /// unknown kinds. Pure.
    pub fn repair_presets(&self) -> &'static [RackRepairPreset] {
        match self.known_kind() {
            Some(kind) => rack_repair_presets(kind),
            None => &[],
        }
    }

    /// Partial-merge `preset` into this slot's params through the
    /// sanitizing setters ([`Self::set_param_f64`] per listed key):
    /// exactly web's `{ ...draft, ...preset.params }` then sanitize
    /// (`RepairEffectEditor.tsx:93-114`). Params the preset does
    /// not list (e.g. deEss `attack`/`release`/`listen`) keep their
    /// current values; listed values clamp/round via their specs,
    /// so an out-of-range table value can never store dirty.
    ///
    /// `preset.id` must name a factory preset of this slot's kind;
    /// a preset from another kind (or any preset on a non-repair /
    /// unknown slot) returns `false` and mutates nothing. Returns
    /// `true` iff the preset was applied.
    pub fn apply_repair_preset(&mut self, preset: &RackRepairPreset) -> bool {
        if !self
            .repair_presets()
            .iter()
            .any(|entry| entry.id == preset.id)
        {
            return false;
        }
        for (key, value) in preset.params {
            if let Some(spec) = self.param_spec(key) {
                self.set_param_f64(spec, *value);
            }
        }
        true
    }

    /// [`Self::apply_repair_preset`] by factory preset `id` for
    /// this slot's kind (the panel picker's capture-then-apply
    /// path). An unknown id — or a non-repair/unknown slot —
    /// returns `false` and mutates nothing.
    pub fn apply_repair_preset_by_id(&mut self, id: &str) -> bool {
        let Some(preset) = self.repair_presets().iter().find(|entry| entry.id == id) else {
            return false;
        };
        self.apply_repair_preset(preset)
    }
}

/// Parse a compressor sidechain key (`"track:<id>"` / `"bus:<id>"`,
/// web `parseKeySource` in `sidechain.ts`): `Some((kind, id))` with
/// a non-empty id, else `None`. Pure.
pub fn parse_rack_key_source(value: &str) -> Option<(&str, &str)> {
    let (kind, id) = value.split_once(':')?;
    if (kind == "track" || kind == "bus") && !id.is_empty() {
        Some((kind, id))
    } else {
        None
    }
}

/// Whether `value` is a web-valid sidechain key for storage:
/// [`parse_rack_key_source`] accepts it and it is at most 160 chars
/// (the web `sanitizeRackEffectParams` limit). Pure.
pub fn is_valid_rack_key_source(value: &str) -> bool {
    value.len() <= 160 && parse_rack_key_source(value).is_some()
}

/// JSON value for a sanitized numeric param: whole numbers store as
/// integers (matching the seeded web defaults' shape, e.g. mode
/// indices), fractions as f64. Caller passes a finite value (see
/// [`RackParamSpec::sanitize`]); a non-finite slip falls back to 0.
fn rack_param_json_value(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= i64::MAX as f64 {
        serde_json::json!(value as i64)
    } else {
        serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or_else(|| serde_json::json!(0))
    }
}

/// A fresh, enabled view for `kind`, minted against `existing` so
/// its id is unique among current slots, with `params` seeded from
/// [`default_rack_effect_params`] (the web defaults for the kind).
/// Pure.
pub fn make_effect_view(
    kind: AudioRackEffectKind,
    existing: &[AudioRackEffectView],
) -> AudioRackEffectView {
    AudioRackEffectView {
        id: unique_effect_id(kind.as_str(), existing),
        kind: kind.as_str().to_string(),
        enabled: true,
        params: default_rack_effect_params(kind),
        automation: None,
        extra: BTreeMap::new(),
    }
}

/// A whole rack as shown/edited by the panel: the effect slots in
/// rack order plus the model's bus volume/pan, carried faithfully
/// (no clamping here — core's `sanitizeAudioRack` owns that on load
/// in the web editor; a dirty stored value displays as stored).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AudioRackView {
    /// Effect slots, in rack (signal-chain) order.
    pub effects: Vec<AudioRackEffectView>,
    /// Linear bus volume 0..4 (1 = 0 dB), when the model carries one.
    pub volume: Option<f64>,
    /// Track pan -1..1, when the model carries one.
    pub pan: Option<f64>,
    /// Unknown rack keys (`model::AudioRack.extra`, flattened in the
    /// model), carried verbatim under the `extra` key here and not
    /// edited here (T3074). Omitted on serialize when empty, so an
    /// extra-less rack serializes exactly as in preset format v1.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

impl AudioRackView {
    /// View from a persistence-model rack (effects converted in
    /// order; `extra` cloned).
    pub fn from_model(rack: &model::AudioRack) -> Self {
        Self {
            effects: effect_views_from_model(&rack.effects),
            volume: rack.volume,
            pan: rack.pan,
            extra: rack.extra.clone(),
        }
    }

    /// Persistence-model rack: effects via
    /// [`AudioRackEffectView::to_model`], with this view's `extra`
    /// carried over (T3074; a view with empty `extra` therefore
    /// still mints an empty model `extra`). Prefer
    /// [`Self::apply_to_model`] when editing an existing rack.
    pub fn to_model(&self) -> model::AudioRack {
        model::AudioRack {
            effects: self.effects.iter().map(AudioRackEffectView::to_model).collect(),
            volume: self.volume,
            pan: self.pan,
            extra: self.extra.clone(),
        }
    }

    /// Model rack with this view's effects/volume/pan. This view's
    /// `extra` wins when non-empty (T3074: a preset's rack-level
    /// extra restores onto the target); otherwise `base.extra` is
    /// preserved. Per slot, matched by id, the same rule applies to
    /// `automation`/`extra` (see
    /// [`AudioRackEffectView::apply_to_model`]). Slots the base does
    /// not have are minted via `to_model` (carrying the view slot's
    /// own automation/extra); base slots absent from the view are
    /// dropped. Unedited round trip: `apply_to_model(from_model(x), x) == x`.
    pub fn apply_to_model(&self, base: &model::AudioRack) -> model::AudioRack {
        let effects = self
            .effects
            .iter()
            .map(|effect| match base.effects.iter().find(|b| b.id == effect.id) {
                Some(base_effect) => effect.apply_to_model(base_effect),
                None => effect.to_model(),
            })
            .collect();
        model::AudioRack {
            effects,
            volume: self.volume,
            pan: self.pan,
            extra: if self.extra.is_empty() {
                base.extra.clone()
            } else {
                self.extra.clone()
            },
        }
    }

    /// Number of effect slots.
    pub fn len(&self) -> usize {
        self.effects.len()
    }

    /// Whether the rack has no effect slots.
    pub fn is_empty(&self) -> bool {
        self.effects.is_empty()
    }

    /// Whether additions have reached [`MAX_RACK_EFFECTS`].
    pub fn is_full(&self) -> bool {
        self.effects.len() >= MAX_RACK_EFFECTS
    }

    /// Number of slots currently enabled (not bypassed).
    pub fn enabled_count(&self) -> usize {
        self.effects.iter().filter(|effect| effect.enabled).count()
    }

    /// Number of slots currently bypassed.
    pub fn bypassed_count(&self) -> usize {
        self.effects.len() - self.enabled_count()
    }

    /// Append a fresh enabled effect of `kind` (params seeded from
    /// [`default_rack_effect_params`], unique id) and return it.
    /// `None` — rack unchanged — when the rack is already at
    /// [`MAX_RACK_EFFECTS`].
    pub fn add_effect(
        &mut self,
        kind: AudioRackEffectKind,
    ) -> Option<AudioRackEffectView> {
        if self.is_full() {
            return None;
        }
        let effect = make_effect_view(kind, &self.effects);
        self.effects.push(effect.clone());
        Some(effect)
    }

    /// Remove the slot at `index`, returning it; `None` (rack
    /// unchanged) when out of bounds.
    pub fn remove_effect(&mut self, index: usize) -> Option<AudioRackEffectView> {
        if index < self.effects.len() {
            Some(self.effects.remove(index))
        } else {
            None
        }
    }

    /// Set the enabled toggle of the slot at `index`. Returns
    /// whether the index was in bounds.
    pub fn set_effect_enabled(&mut self, index: usize, enabled: bool) -> bool {
        match self.effects.get_mut(index) {
            Some(effect) => {
                effect.set_enabled(enabled);
                true
            }
            None => false,
        }
    }

    /// Flip the enabled/bypass toggle of the slot at `index`.
    /// Returns whether the index was in bounds (and thus flipped).
    pub fn toggle_effect_enabled(&mut self, index: usize) -> bool {
        match self.effects.get_mut(index) {
            Some(effect) => {
                effect.toggle_enabled();
                true
            }
            None => false,
        }
    }
}

impl From<&model::AudioRack> for AudioRackView {
    fn from(rack: &model::AudioRack) -> Self {
        Self::from_model(rack)
    }
}

impl From<model::AudioRack> for AudioRackView {
    fn from(rack: model::AudioRack) -> Self {
        Self::from_model(&rack)
    }
}

impl From<&AudioRackView> for model::AudioRack {
    /// Same fresh-rack semantics as [`AudioRackView::to_model`].
    fn from(view: &AudioRackView) -> Self {
        view.to_model()
    }
}

impl From<AudioRackView> for model::AudioRack {
    /// Same fresh-rack semantics as [`AudioRackView::to_model`].
    fn from(view: AudioRackView) -> Self {
        view.to_model()
    }
}

/// View for a persistence-model rack. Pure.
pub fn rack_view_from_model(rack: &model::AudioRack) -> AudioRackView {
    AudioRackView::from_model(rack)
}

/// Total number of effect slots in `rack` (enabled and bypassed
/// alike). Free-function form of [`AudioRackView::len`]. Pure.
pub fn rack_effect_count(rack: &AudioRackView) -> usize {
    rack.effects.len()
}

/// Number of slots in `rack` currently enabled
/// (`effects.iter().filter(|effect| effect.enabled)`); kind is
/// irrelevant, unknown kinds count like known ones. Free-function
/// form of [`AudioRackView::enabled_count`]. Pure.
pub fn rack_enabled_effect_count(rack: &AudioRackView) -> usize {
    rack.effects.iter().filter(|effect| effect.enabled).count()
}

/// Whether `rack` is bypassed as a whole: no slot is enabled
/// (`rack_enabled_effect_count(rack) == 0`). This includes the
/// empty rack — with no effects there is nothing contributing, so
/// an empty rack is bypassed — as well as a rack whose every slot
/// is disabled. Pure.
pub fn rack_is_bypassed(rack: &AudioRackView) -> bool {
    rack_enabled_effect_count(rack) == 0
}

/// First effect in `rack` whose stored [`AudioRackEffectView::kind`]
/// equals `kind`, or `None` if there is no such effect. Pure.
///
/// The query `kind` is trimmed of surrounding whitespace first; a
/// blank query (empty or whitespace-only after trimming) yields
/// `None` without matching — not even an effect whose stored `kind`
/// is blank. Comparison against the stored `kind` is otherwise
/// exact (case-sensitive, stored raw wire string verbatim — trimming
/// the query does not make it case-insensitive, and untrimmed stored
/// whitespace does not match). Because `kind` is the raw open-union
/// string, unknown kinds preserved verbatim (e.g. `"futureFx"`, for
/// which [`AudioRackEffectView::known_kind`] is `None`) are findable
/// by their exact string, like known ones. Duplicate kinds are not
/// rejected: the first match in rack (signal-chain) order wins, as
/// documented here and in [`rack_effect_index_by_kind`], which this
/// delegates to so the two helpers cannot disagree.
pub fn rack_effect_by_kind<'a>(
    rack: &'a AudioRackView,
    kind: &str,
) -> Option<&'a AudioRackEffectView> {
    let index = rack_effect_index_by_kind(rack, kind)?;
    Some(&rack.effects[index])
}

/// Index of the first effect in `rack` whose stored
/// [`AudioRackEffectView::kind`] equals `kind`, or `None` if there
/// is no such effect. Pure.
///
/// Same rule as [`rack_effect_by_kind`]: the query `kind` is trimmed,
/// a blank query yields `None`, comparison against the stored raw
/// `kind` string is otherwise exact (case-sensitive, stored value
/// verbatim, unknown kinds included), and the first match in rack
/// order wins when a kind appears more than once.
pub fn rack_effect_index_by_kind(rack: &AudioRackView, kind: &str) -> Option<usize> {
    let kind = kind.trim();
    if kind.is_empty() {
        return None;
    }
    rack.effects.iter().position(|effect| effect.kind == kind)
}

/// Drop every param entry whose value is not a finite number, in
/// place: for each effect in `rack`, retain only the `params`
/// entries with finite numeric values (integers/floats kept exactly
/// as stored; strings — numeric-looking ones included — bools,
/// nulls, arrays and objects, and any non-finite number, are
/// dropped), with one narrow exception: a `noiseReduction`
/// effect's `focus` entry is retained when it is one of web's
/// seven focus strings (`balanced`, `speech`, `whiteNoise`,
/// `music`, `heavy`, `wind`, `hum`), so the web-seeded default
/// `focus = "balanced"` survives this cleanup (the T2887 audit's
/// sanitize trap). Any other string — a compressor `keySource`
/// included — is still dropped here; nothing else changes: effect
/// order, ids, kinds, `enabled` toggles, and the rack
/// `volume`/`pan` are untouched.
///
/// Dropped entries are not replaced with defaults — they are simply
/// removed. That is safe for the numeric params because the
/// filter-chain builders sanitize on the fly and default missing
/// params (`rack_param_f64`: a missing, non-numeric or non-finite
/// value falls back to the core spec default), so a removed entry
/// behaves exactly like an absent one there. Pure state cleanup —
/// no DSP, and no clamping into per-param ranges (that remains the
/// builders' job).
pub fn sanitize_rack_params(rack: &mut AudioRackView) {
    for effect in &mut rack.effects {
        let is_noise_reduction = effect.kind == "noiseReduction";
        effect.params.retain(|key, value| {
            value.as_f64().is_some_and(f64::is_finite)
                || (is_noise_reduction
                    && key == "focus"
                    && matches!(
                        value.as_str(),
                        Some(
                            "balanced"
                                | "speech"
                                | "whiteNoise"
                                | "music"
                                | "heavy"
                                | "wind"
                                | "hum"
                        )
                    ))
        });
    }
}

/// Clone `rack`, then [`sanitize_rack_params`] the clone: the result
/// carries only finite numeric param entries (plus a valid
/// `noiseReduction.focus` string; see that function for exactly
/// what is dropped and why removal needs no default). The input
/// rack is not modified; `enabled` toggles and all other fields
/// carry over unchanged.
pub fn sanitized_rack(rack: &AudioRackView) -> AudioRackView {
    let mut sanitized = rack.clone();
    sanitize_rack_params(&mut sanitized);
    sanitized
}

/// Harden a rack just loaded from the chain-presets file, in place
/// (T3042 hardening of the T3041 audit's P2; the reference behavior
/// is web's `sanitizeAudioRack` / `sanitizeRackEffectParams` in
/// `track-audio-rack.ts:263-309, 220-243`). Applied by
/// [`load_rack_preset`] to the one entry it returns, so dirty file
/// values can never reach the panel or `apply_to_model` verbatim:
///
/// - effects are capped at the first [`MAX_RACK_EFFECTS`] (12) slots,
///   in stored order;
/// - duplicate slot ids are deduped web-style: the first occurrence
///   keeps its id, a repeat gets `-<index>` appended (repeated while
///   the result still collides); a blank id is minted fresh as
///   `rackfx-<kind>-<n>` with the smallest unused `n`;
/// - `volume` clamps to `0..=4` and `pan` to `-1..=1`; a non-finite
///   either becomes `None`;
/// - for **known** kinds, params are sanitized per spec: only keys
///   with a numeric spec survive, finite numbers (stored bools count
///   as 1/0, as in [`AudioRackEffectView::param_f64`]) are clamped /
///   discrete-rounded via [`RackParamSpec::sanitize`] and stored back
///   in the seeded shape, and non-finite/non-numeric entries for a
///   spec key are dropped. Missing params are **not** backfilled
///   with defaults (a sparse stored rack stays sparse, so in-range
///   presets round-trip unchanged);
/// - the two string params survive spec-aware — compressor
///   `keySource` when web-valid (`track:<id>`/`bus:<id>`, ≤160
///   chars) and `noiseReduction.focus` when one of
///   [`NOISE_REDUCTION_FOCUS_OPTIONS`] — and are dropped otherwise;
/// - `automation`/`extra` (T3074, preset format v2) survive
///   verbatim except for the automation finiteness filter in
///   [`sanitize_loaded_automation`]: points with a non-finite or
///   negative `time` or a non-finite `value` drop, `-0.0`
///   normalizes to `0.0`, lanes sort ascending by time, and lanes
///   left empty (or an `automation` map left empty) drop to absent.
///   `extra` values are never inspected.
///
/// Deliberately **not** [`sanitize_rack_params`]: that cleanup drops
/// every string entry except a valid `focus`, `keySource` included
/// (its documented trap), which would silently unkey every loaded
/// compressor. For **unknown** kinds, params are kept verbatim
/// (native preserve policy; the web editor drops such slots on its
/// side) — only the cap/dedup/volume/pan rules above apply.
pub fn sanitize_loaded_rack_preset(rack: &mut AudioRackView) {
    sanitize_loaded_rack_preset_impl(rack);
}

/// Finiteness filter for one loaded effect's automation lanes
/// (T3074): points with a non-finite or negative `time` or a
/// non-finite `value` drop, `-0.0` times/values normalize to `0.0`,
/// the rest sort ascending by time, and lanes left empty — or an
/// `automation` map left empty — become absent (`None`). This
/// mirrors the drop/sort half of the house lane sanitizers
/// (`audio_mixdown`'s `sanitize_automation_lane`, which is private
/// and volume/pan-ranged, so no value clamp is applied here: the
/// valid value range is param-specific and any clamp belongs to a
/// future lane-aware pass, not spec-naive guessing). `extra` is
/// deliberately untouched (carried verbatim).
fn sanitize_loaded_automation(effect: &mut AudioRackEffectView) {
    let Some(lanes) = effect.automation.take() else {
        return;
    };
    let mut kept: BTreeMap<String, Vec<model::AutomationPoint>> = BTreeMap::new();
    for (param, points) in lanes {
        let mut lane: Vec<model::AutomationPoint> = points
            .into_iter()
            .filter(|point| {
                point.time.is_finite() && point.time >= 0.0 && point.value.is_finite()
            })
            .map(|mut point| {
                if point.time == 0.0 {
                    point.time = 0.0;
                }
                if point.value == 0.0 {
                    point.value = 0.0;
                }
                point
            })
            .collect();
        lane.sort_by(|left, right| left.time.total_cmp(&right.time));
        if !lane.is_empty() {
            kept.insert(param, lane);
        }
    }
    effect.automation = (!kept.is_empty()).then_some(kept);
}

fn sanitize_loaded_rack_preset_impl(rack: &mut AudioRackView) {
    rack.effects.truncate(MAX_RACK_EFFECTS);
    rack.volume = rack
        .volume
        .and_then(|volume| volume.is_finite().then_some(volume.clamp(0.0, 4.0)));
    rack.pan = rack
        .pan
        .and_then(|pan| pan.is_finite().then_some(pan.clamp(-1.0, 1.0)));

    let mut seen: Vec<String> = Vec::new();
    for (index, effect) in rack.effects.iter_mut().enumerate() {
        if effect.id.trim().is_empty() {
            let mut n = 1usize;
            loop {
                let candidate = format!("rackfx-{}-{n}", effect.kind);
                if !seen.contains(&candidate) {
                    effect.id = candidate;
                    break;
                }
                n += 1;
            }
        }
        if seen.contains(&effect.id) {
            let mut candidate = effect.id.clone();
            while seen.contains(&candidate) {
                candidate = format!("{candidate}-{index}");
            }
            effect.id = candidate;
        }
        seen.push(effect.id.clone());

        // Automation finiteness filter applies to every slot,
        // known kind or not (T3074); `extra` is carried verbatim.
        sanitize_loaded_automation(effect);

        let Some(kind) = effect.known_kind() else {
            continue;
        };
        let mut retained: BTreeMap<String, Value> = BTreeMap::new();
        for spec in rack_effect_param_specs(kind) {
            let Some(value) = effect.params.get(spec.key) else {
                continue;
            };
            let numeric = match value {
                Value::Bool(on) => Some(if *on { 1.0 } else { 0.0 }),
                _ => value.as_f64().filter(|number| number.is_finite()),
            };
            if let Some(numeric) = numeric {
                retained.insert(
                    spec.key.to_string(),
                    rack_param_json_value(spec.sanitize(numeric)),
                );
            }
        }
        if kind == AudioRackEffectKind::Compressor {
            if let Some(key) = effect
                .params
                .get(KEY_SOURCE_PARAM)
                .and_then(Value::as_str)
            {
                if is_valid_rack_key_source(key) {
                    retained.insert(
                        KEY_SOURCE_PARAM.to_string(),
                        serde_json::json!(key),
                    );
                }
            }
        }
        if kind == AudioRackEffectKind::NoiseReduction {
            if let Some(focus) = effect
                .params
                .get(NOISE_REDUCTION_FOCUS_PARAM)
                .and_then(Value::as_str)
            {
                if NOISE_REDUCTION_FOCUS_OPTIONS.contains(&focus) {
                    retained.insert(
                        NOISE_REDUCTION_FOCUS_PARAM.to_string(),
                        serde_json::json!(focus),
                    );
                }
            }
        }
        effect.params = retained;
    }
}

/// Linear bus volume of `rack`: the stored [`AudioRackView::volume`]
/// exactly as carried (no clamping or sanitizing — a dirty stored
/// value, including a non-positive or non-finite one, is returned as
/// stored, matching the view's faithful-carry rule), or `1.0` (unity)
/// when the model carries no volume (`None`). Pure.
pub fn rack_master_volume_linear(rack: &AudioRackView) -> f64 {
    rack.volume.unwrap_or(1.0)
}

/// Bus volume of `rack` in dB: `20 * log10` of the stored linear
/// [`AudioRackView::volume`]. Pure.
///
/// - `None` (the model carries no volume) is unity: `0.0` dB,
///   matching [`rack_master_volume_linear`]'s `1.0`.
/// - A finite non-positive volume (`<= 0.0`, `-0.0` included) has no
///   dB value (`log10` is undefined at/below zero), so it reports the
///   finite floor [`crate::mixer::MIN_GAIN_DB`] (`-60.0` dB) rather
///   than `-inf` — the same floor `mixer` uses for a silenced fader.
///   A finite positive volume whose dB value falls below that floor
///   (e.g. `0.0001` -> `-80` dB) is floored to [`crate::mixer::MIN_GAIN_DB`]
///   the same way.
/// - A non-finite volume (`NaN`, `±inf`) falls back to unity
///   (`0.0` dB), mirroring `mixer::clamp_gain_db`.
///
/// There is deliberately no ceiling clamp: the model's documented
/// `0..4` range tops out at `20 * log10(4) ~= 12.04` dB (just above
/// the mixer's `12` dB fader maximum), and a dirty stored value above
/// `4.0` converts plainly rather than saturating.
pub fn rack_master_volume_db(rack: &AudioRackView) -> f32 {
    match rack.volume {
        None => 0.0,
        Some(volume) if !volume.is_finite() => 0.0,
        Some(volume) if volume <= 0.0 => crate::mixer::MIN_GAIN_DB,
        Some(volume) => {
            let db = 20.0 * volume.log10();
            if db <= f64::from(crate::mixer::MIN_GAIN_DB) {
                crate::mixer::MIN_GAIN_DB
            } else {
                db as f32
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Panel state (rack + add-effect menu)
// ---------------------------------------------------------------------------

/// Kind of [`AudioRackPanelState::preset_status`]: whether the
/// latest rack-preset operation succeeded ([`Self::Info`]) or
/// failed ([`Self::Error`] — a file IO/parse error, a not-found
/// name, or a blank save name). The Presets section renders `Info`
/// as the small weak label and `Error` in red (the
/// `export_dialog::PresetStatusKind` pattern), so a failure is
/// never mistaken for a success.
///
/// Meaningful only while `preset_status` is `Some(..)`: clearing
/// the status resets it to the default `Info`. Panel-state only,
/// like the status it qualifies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RackPresetStatusKind {
    /// The preset operation succeeded (e.g. `"Loaded preset
    /// {name}"`, `"Saved preset {name}"`); rendered as a small
    /// weak label.
    #[default]
    Info,
    /// The preset operation failed (a file error, or a
    /// not-found / blank-name outcome); rendered in red.
    Error,
}

/// Reason shown in place of the chain Presets section while
/// [`AudioRackPanelState::multi_clip_mode`] is set: in a
/// multi-selection the host skips write-back, so preset load/save
/// edits would silently never persist (T3041 audit §2c Limit 2).
pub const MULTI_CLIP_PRESETS_REASON: &str =
    "Chain presets unavailable in multi-clip mode (edits are not saved)";

/// State for the audio rack panel prototype: the rack being edited
/// and whether the add-effect menu (the known-kind list) is open.
/// Menu state lives here — not in egui temporaries — so the list
/// stays open across frames until the panel closes it.
///
/// The preset fields are panel-state only (never part of the rack
/// or its model conversion): the cached preset-name list, the
/// name-field draft, and the status line for the Presets section
/// (see the module docs for the host-refresh follow-up).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioRackPanelState {
    /// Rack under edit.
    pub rack: AudioRackView,
    /// Whether the add-effect menu (known-kind list) is showing.
    pub add_menu_open: bool,
    /// Sorted names of the saved rack presets offered by the
    /// Presets section (default empty). Populated only by an
    /// explicit [`Self::refresh_presets`] call (the render path
    /// never hits the filesystem per frame) and by the panel's
    /// own successful saves/deletes; a failed refresh clears it
    /// and reports the error in [`Self::preset_status`].
    pub preset_names: Vec<String>,
    /// Text typed into the Presets section's name field (default
    /// empty). This is the draft name handed to
    /// [`Self::save_current_preset`] when "Save preset" is
    /// clicked, and the Presets list highlights the entry whose
    /// (trimmed) name equals it; loading a preset overwrites it
    /// with that preset's name.
    pub preset_name_draft: String,
    /// Latest rack-preset operation status shown under the
    /// Presets row (default `None`). Set exactly by the preset
    /// methods below (`"Loaded preset {name}"`,
    /// `"Saved preset {name}"`, `"Deleted preset {name}"`,
    /// `"Preset not found: {name}"`, `"Preset name must not be
    /// empty"`, or a file error string), and cleared by a
    /// successful [`Self::refresh_presets`]. Written together
    /// with [`Self::preset_status_kind`] by
    /// [`Self::set_preset_status_info`] /
    /// [`Self::set_preset_status_error`]; assign through those
    /// setters rather than directly, so the kind never lags.
    pub preset_status: Option<String>,
    /// Kind of [`Self::preset_status`] (see
    /// [`RackPresetStatusKind`]): `Info` for a success message,
    /// `Error` for a failure, so the section can render failures
    /// in red. Default `Info`; meaningful only while
    /// `preset_status` is `Some(..)`.
    pub preset_status_kind: RackPresetStatusKind,
    /// Whether the host is showing this panel for a multi-clip
    /// selection (default `false`). The panel cannot see the app
    /// selection itself, so the host sets this when it seeds the
    /// state for a multi-selection (where its write-back is
    /// skipped): while set, [`render_audio_rack_panel`] replaces
    /// the chain Presets section with [`MULTI_CLIP_PRESETS_REASON`]
    /// instead of inert load/save controls. Panel-only state,
    /// like the other preset fields; never part of the rack or
    /// its model conversion.
    pub multi_clip_mode: bool,
}

impl AudioRackPanelState {
    /// Panel state over `rack`, add-effect menu closed and the
    /// Presets section empty (no presets loaded until
    /// [`Self::refresh_presets`] is called).
    pub fn new(rack: AudioRackView) -> Self {
        Self {
            rack,
            add_menu_open: false,
            preset_names: Vec::new(),
            preset_name_draft: String::new(),
            preset_status: None,
            preset_status_kind: RackPresetStatusKind::Info,
            multi_clip_mode: false,
        }
    }

    /// Panel state seeded from a persistence-model rack.
    pub fn from_model(rack: &model::AudioRack) -> Self {
        Self::new(AudioRackView::from_model(rack))
    }

    /// Mark whether the host is showing this panel for a
    /// multi-clip selection (see [`Self::multi_clip_mode`]); while
    /// set, the chain Presets section is gated off with
    /// [`MULTI_CLIP_PRESETS_REASON`]. Panel-only state: never part
    /// of the rack or its model conversion.
    pub fn set_multi_clip_mode(&mut self, multi_clip_mode: bool) {
        self.multi_clip_mode = multi_clip_mode;
    }

    /// Whether this panel is showing for a multi-clip selection
    /// (see [`Self::multi_clip_mode`]). Pure.
    pub fn is_multi_clip_mode(&self) -> bool {
        self.multi_clip_mode
    }

    /// Open the add-effect menu.
    pub fn open_add_menu(&mut self) {
        self.add_menu_open = true;
    }

    /// Close the add-effect menu.
    pub fn close_add_menu(&mut self) {
        self.add_menu_open = false;
    }

    /// Flip the add-effect menu open/closed.
    pub fn toggle_add_menu(&mut self) {
        self.add_menu_open = !self.add_menu_open;
    }

    /// Whether the add-effect menu is showing.
    pub fn is_add_menu_open(&self) -> bool {
        self.add_menu_open
    }

    /// Add a fresh enabled effect of `kind` and close the menu
    /// (mirroring a dropdown selection). Returns the added slot;
    /// `None` — menu state unchanged — when the rack is full.
    pub fn add_effect(
        &mut self,
        kind: AudioRackEffectKind,
    ) -> Option<AudioRackEffectView> {
        let added = self.rack.add_effect(kind)?;
        self.close_add_menu();
        Some(added)
    }

    /// [`Self::add_effect`] by core wire string. Unknown kinds are
    /// rejected (`None`, nothing mutated, menu untouched) rather
    /// than added under a guessed label.
    pub fn add_effect_by_wire_str(
        &mut self,
        wire: &str,
    ) -> Option<AudioRackEffectView> {
        let kind = AudioRackEffectKind::from_wire_str(wire)?;
        self.add_effect(kind)
    }

    /// Remove the slot at `index`; see
    /// [`AudioRackView::remove_effect`].
    pub fn remove_effect(&mut self, index: usize) -> Option<AudioRackEffectView> {
        self.rack.remove_effect(index)
    }

    /// Flip the enabled/bypass toggle of slot `index`; see
    /// [`AudioRackView::toggle_effect_enabled`].
    pub fn toggle_effect_enabled(&mut self, index: usize) -> bool {
        self.rack.toggle_effect_enabled(index)
    }

    /// Fresh persistence-model rack for this state; see
    /// [`AudioRackView::to_model`].
    pub fn to_model(&self) -> model::AudioRack {
        self.rack.to_model()
    }

    /// Model rack with this state's edits, preserving `base`'s
    /// rack-level `extra` and per-slot automation/extra; see
    /// [`AudioRackView::apply_to_model`].
    pub fn apply_to_model(&self, base: &model::AudioRack) -> model::AudioRack {
        self.rack.apply_to_model(base)
    }
}

// ---------------------------------------------------------------------------
// Rack view / panel state for a track (project lookup)
// ---------------------------------------------------------------------------

/// The model audio rack of the track identified by `track_id`, if any:
/// the first track in the main timeline whose trimmed `id` equals the
/// trimmed query. Shared by [`rack_view_for_track`] and
/// [`rack_panel_state_for_track`] so the two lookups cannot disagree.
fn track_audio_rack_for_id<'a>(
    project: &'a model::ProjectFile,
    track_id: &str,
) -> Option<&'a model::AudioRack> {
    let needle = track_id.trim();
    if needle.is_empty() {
        return None;
    }
    let track = project
        .project
        .timeline
        .tracks
        .iter()
        .find(|track| track.id.trim() == needle)?;
    track.audio_rack.as_ref()
}

/// View of the audio rack on the track identified by `track_id`, or
/// `None` if there is no such rack. Pure: `project` is never mutated.
///
/// The query `track_id` is trimmed first; a blank query (empty or
/// whitespace-only after trimming) yields `None` without matching —
/// not even a track whose stored id is blank. Search scope is
/// `project.project.timeline.tracks` (the main timeline) in stored
/// order, comparing the trimmed query against each track's trimmed
/// `id` exactly (case-sensitive); the first match wins when a
/// hand-edited file duplicates an id. Sequences' own timelines
/// (`project.project.sequences[].timeline.tracks`) are deliberately
/// not searched. `None` when no track matches, or when the first
/// matching track's `audio_rack` is `None`.
///
/// Conversion delegates to [`rack_view_from_model`], so the effects
/// (in rack order, params untouched), `volume` and `pan` are
/// preserved faithfully, and a model's `bypassed` becomes
/// `enabled = !bypassed` — bypassed stays bypassed, never inverted.
pub fn rack_view_for_track(
    project: &model::ProjectFile,
    track_id: &str,
) -> Option<AudioRackView> {
    Some(rack_view_from_model(track_audio_rack_for_id(
        project, track_id,
    )?))
}

/// Panel state seeded from the audio rack on the track identified by
/// `track_id`, or `None` if there is no such rack. Pure: `project` is
/// never mutated.
///
/// Same lookup rule as [`rack_view_for_track`]: the query is trimmed
/// (blank yields `None`), the main timeline
/// (`project.project.timeline.tracks`) is searched in order with
/// trimmed, case-sensitive id comparison and the first match winning,
/// sequences' timelines are not searched, and a missing track or a
/// `None` `audio_rack` yields `None`. Conversion delegates to
/// [`AudioRackPanelState::from_model`], so effects, `volume`/`pan`
/// and bypass state carry over exactly as in [`rack_view_for_track`]
/// (and the add-effect menu starts closed).
pub fn rack_panel_state_for_track(
    project: &model::ProjectFile,
    track_id: &str,
) -> Option<AudioRackPanelState> {
    Some(AudioRackPanelState::from_model(track_audio_rack_for_id(
        project, track_id,
    )?))
}

// Master rack: the timeline-level counterpart of the track lookups
// above, reading `Timeline.master_audio_rack`.

/// The model audio rack on the main timeline's master bus
/// (`Timeline.master_audio_rack`), if any. Shared by
/// [`rack_view_for_master`] and [`rack_panel_state_for_master`] so
/// the two lookups cannot disagree.
fn master_audio_rack_for_project<'a>(
    project: &'a model::ProjectFile,
) -> Option<&'a model::AudioRack> {
    project.project.timeline.master_audio_rack.as_ref()
}

/// View of the master audio rack
/// (`project.project.timeline.master_audio_rack`), or `None` if the
/// timeline carries no master rack. Pure: `project` is never mutated.
///
/// `None` is returned exactly when `Timeline.master_audio_rack` is
/// `None`: no empty/default rack is fabricated, and there is no
/// fallback to any track's `audio_rack` (or to a sequence timeline's
/// master rack — only the main timeline is consulted). Conversion
/// delegates to [`rack_view_from_model`], so the effects (in rack
/// order, params untouched), `volume` and `pan` are preserved
/// faithfully, and a model's `bypassed` becomes
/// `enabled = !bypassed` — bypassed stays bypassed, never inverted.
pub fn rack_view_for_master(project: &model::ProjectFile) -> Option<AudioRackView> {
    Some(rack_view_from_model(master_audio_rack_for_project(project)?))
}

/// Panel state seeded from the master audio rack
/// (`project.project.timeline.master_audio_rack`), or `None` if the
/// timeline carries no master rack. Pure: `project` is never mutated.
///
/// Same rule as [`rack_view_for_master`]: `None` exactly when
/// `Timeline.master_audio_rack` is `None`, with no fabricated rack
/// and no fallback to a track rack. Conversion delegates to
/// [`AudioRackPanelState::from_model`], so effects, `volume`/`pan`
/// and bypass state carry over exactly as in
/// [`rack_view_for_master`] (and the add-effect menu starts closed).
pub fn rack_panel_state_for_master(
    project: &model::ProjectFile,
) -> Option<AudioRackPanelState> {
    Some(AudioRackPanelState::from_model(
        master_audio_rack_for_project(project)?,
    ))
}

// ---------------------------------------------------------------------------
// Export filter chain (pure builder — no DSP itself; consumed by audio_mixdown)
// ---------------------------------------------------------------------------

/// Format a finite ffmpeg numeric value compactly: up to 4 decimal
/// places, trailing zeros (and a bare dot) trimmed, `-0` normalised
/// to `0`. Mirrors `effects::format_ffmpeg_number` / the color grade
/// builders so every chain builder formats shared values identically.
/// Callers pass sanitized (finite) values.
fn format_rack_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let mut text = format!("{value:.4}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" {
        text = "0".to_string();
    }
    text
}

/// Read one numeric rack param with core's sanitize semantics
/// (`sanitizeRackEffectParams` in `track-audio-rack.ts`): a finite
/// numeric value clamps into `min..=max`; a missing, non-numeric or
/// non-finite value falls back to the core spec `default`. The
/// ranges/defaults passed in are the core `RackParamSpec` /
/// repair-definition values for that param.
fn rack_param_f64(
    params: &BTreeMap<String, Value>,
    key: &str,
    default: f64,
    min: f64,
    max: f64,
) -> f64 {
    match params.get(key).and_then(Value::as_f64) {
        Some(value) if value.is_finite() => value.clamp(min, max),
        _ => default,
    }
}

/// dB to linear gain, `10^(dB/20)` (core's `dbToLinear`).
fn rack_db_to_linear(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// Build the ffmpeg `-af` segment for one enabled rack effect, or
/// `None` when the kind has no honest linear-chain ffmpeg equivalent
/// (see [`audio_fx_filter_chain`] for the mapped subset; everything
/// else is skipped, never approximated under a guessed filter).
/// Pure: `effect` is only read; its params are sanitized on the fly
/// with `rack_param_f64`.
fn rack_effect_filter_segment(effect: &AudioRackEffectView) -> Option<String> {
    let kind = effect.known_kind()?;
    let params = &effect.params;
    match kind {
        AudioRackEffectKind::Gain => {
            // `gainDb` (-24..24 dB, default 0) -> linear `volume=`.
            let db = rack_param_f64(params, "gainDb", 0.0, -24.0, 24.0);
            if db == 0.0 {
                None // neutral: a 0 dB gain stage contributes nothing
            } else {
                Some(format!(
                    "volume={}",
                    format_rack_number(rack_db_to_linear(db))
                ))
            }
        }
        AudioRackEffectKind::Eq => {
            // Core bands (track-audio-rack.ts): lowshelf @120 Hz,
            // peaking mid (`midFreq` 200..8000 Hz, `midQ` 0.1..10),
            // highshelf @6 kHz; gains -24..24 dB, default 0. Bands at
            // 0 dB are omitted; the shelf filters carry no slope
            // option because core has no shelf-slope param.
            let low = rack_param_f64(params, "lowGain", 0.0, -24.0, 24.0);
            let mid_gain = rack_param_f64(params, "midGain", 0.0, -24.0, 24.0);
            let mid_freq = rack_param_f64(params, "midFreq", 1000.0, 200.0, 8000.0);
            let mid_q = rack_param_f64(params, "midQ", 1.0, 0.1, 10.0);
            let high = rack_param_f64(params, "highGain", 0.0, -24.0, 24.0);
            let mut segments: Vec<String> = Vec::new();
            if low != 0.0 {
                segments.push(format!(
                    "lowshelf=frequency=120:gain={}",
                    format_rack_number(low)
                ));
            }
            if mid_gain != 0.0 {
                segments.push(format!(
                    "equalizer=frequency={}:width_type=q:width={}:gain={}",
                    format_rack_number(mid_freq),
                    format_rack_number(mid_q),
                    format_rack_number(mid_gain)
                ));
            }
            if high != 0.0 {
                segments.push(format!(
                    "highshelf=frequency=6000:gain={}",
                    format_rack_number(high)
                ));
            }
            if segments.is_empty() {
                None
            } else {
                Some(segments.join(","))
            }
        }
        AudioRackEffectKind::Compressor => {
            // A keyed (sidechain) compressor detects on another
            // signal in core; a plain linear-chain segment cannot
            // represent that, so it is skipped rather than silently
            // becoming an unkeyed compressor. Only a web-valid key
            // (`key_source()`) counts: an invalid in-progress text
            // draft is dropped by the web sanitizer too, i.e.
            // unkeyed here.
            if effect.key_source().is_some() {
                return None;
            }
            // `threshold` -60..0 dB (default -24), `ratio` 1..20
            // (4), `attack`/`release` in seconds -> ffmpeg ms,
            // `knee` 0..40 dB (30) clamped to ffmpeg's 0..20 range,
            // `makeupGain` 0..24 dB (0). Release is additionally
            // capped at 2000 ms in the emitted segment.
            let threshold = rack_param_f64(params, "threshold", -24.0, -60.0, 0.0);
            let ratio = rack_param_f64(params, "ratio", 4.0, 1.0, 20.0);
            let attack_ms = rack_param_f64(params, "attack", 0.003, 0.001, 1.0) * 1000.0;
            let release_ms =
                (rack_param_f64(params, "release", 0.25, 0.01, 3.0) * 1000.0).min(2000.0);
            let knee = rack_param_f64(params, "knee", 30.0, 0.0, 40.0).min(20.0);
            let makeup = rack_param_f64(params, "makeupGain", 0.0, 0.0, 24.0);
            Some(format!(
                "acompressor=threshold={}:ratio={}:attack={}:release={}:knee={}:makeup={}",
                format_rack_number(threshold),
                format_rack_number(ratio),
                format_rack_number(attack_ms),
                format_rack_number(release_ms),
                format_rack_number(knee),
                format_rack_number(makeup)
            ))
        }
        AudioRackEffectKind::Limiter => {
            // `ceiling` -24..0 dB (default -1) -> linear `alimiter`
            // limit; `release` seconds (0.01..1, default 0.1) -> ms.
            // Core has no attack param, so none is emitted (ffmpeg's
            // own `alimiter` attack default applies).
            let ceiling = rack_param_f64(params, "ceiling", -1.0, -24.0, 0.0);
            let release_ms = rack_param_f64(params, "release", 0.1, 0.01, 1.0) * 1000.0;
            Some(format!(
                "alimiter=limit={}:release={}",
                format_rack_number(rack_db_to_linear(ceiling)),
                format_rack_number(release_ms)
            ))
        }
        AudioRackEffectKind::Gate => {
            // Repair-definition params: `threshold` -80..0 dB
            // (default -50), `attack`/`hold`/`release` in seconds ->
            // ffmpeg ms. The core `range` param (closed-state
            // attenuation floor, -80..0 dB) has no `agate`
            // equivalent and is deliberately NOT emitted; `agate`'s
            // own ratio default applies instead.
            let threshold = rack_param_f64(params, "threshold", -50.0, -80.0, 0.0);
            let attack_ms = rack_param_f64(params, "attack", 0.002, 0.0002, 0.2) * 1000.0;
            let hold_ms = rack_param_f64(params, "hold", 0.05, 0.0, 1.0) * 1000.0;
            let release_ms = rack_param_f64(params, "release", 0.15, 0.01, 2.0) * 1000.0;
            Some(format!(
                "agate=threshold={}:attack={}:hold={}:release={}",
                format_rack_number(threshold),
                format_rack_number(attack_ms),
                format_rack_number(hold_ms),
                format_rack_number(release_ms)
            ))
        }
        AudioRackEffectKind::LowPass => {
            // `frequency` 100..20000 Hz (default 12000), `slope`
            // 12..48 dB/oct (default 12). ffmpeg `lowpass` is a
            // single 12 dB/oct stage, so the slope is realised by
            // cascading `slope/12` identical stages (rounded to the
            // nearest whole stage, 1..=4 for sanitized slopes).
            let frequency = rack_param_f64(params, "frequency", 12000.0, 100.0, 20000.0);
            let slope = rack_param_f64(params, "slope", 12.0, 12.0, 48.0);
            let stages = ((slope / 12.0).round() as usize).clamp(1, 4);
            let stage = format!("lowpass=frequency={}", format_rack_number(frequency));
            Some(vec![stage; stages].join(","))
        }
        // Every other known kind is skipped (see the doc comment on
        // `audio_fx_filter_chain` for the reasons per group).
        _ => None,
    }
}

/// Build the ffmpeg `-af` filter chain for a rack, e.g.
/// `"volume=1.9953,acompressor=threshold=-24:ratio=4:attack=3:release=250:knee=20:makeup=0"`.
/// Pure: `state` is never mutated and nothing is run here — the
/// builder produces strings only, like `effects::ffmpeg_filter_chain`.
/// An export consumer now exists (S1, T2887 audit):
/// `audio_mixdown`'s extractor snapshots each track rack through
/// this builder onto `MixdownClip::track_fx_chain` (spliced into
/// that clip's segment) and the master rack onto every clip's
/// `master_fx_chain` (spliced once after `amix`), via its
/// `extractor_rack_fx_chain` helper over
/// `rack_view_from_model`. That is a mixdown/export consumer only:
/// no live-preview consumer is claimed, and the panel itself still
/// runs no DSP. Returns `None` when no enabled effect contributes
/// a segment.
///
/// Enabled effects contribute in rack (signal-chain) order, joined
/// with `,`. Disabled (bypassed) slots, unknown kinds and the
/// unmappable kinds below contribute nothing. Per-effect parameter
/// keys, defaults and clamp ranges are core's (`RackParamSpec` in
/// `track-audio-rack.ts`, repair params in
/// `audio/repair/repair-definitions.ts`); a missing/non-numeric/
/// non-finite param falls back to its core default and numeric
/// params clamp into their core range (see
/// `rack_effect_filter_segment` for the per-kind mapping and its
/// documented limits: seconds become ffmpeg milliseconds, the
/// compressor knee clamps to ffmpeg's 0..20 range, the gate `range`
/// floor and the limiter attack are not emitted, `lowPass` slope is
/// cascaded 12 dB/oct stages, and a sidechain-keyed compressor is
/// skipped). Neutral stages are omitted (`gain` at 0 dB, `eq` bands
/// at 0 dB), matching the other chain builders in this crate.
/// Automation keyframes are not represented: the view carries only
/// static params, so the chain is a static snapshot.
///
/// Mapped kinds (6): `gain` (`volume`), `eq` (`lowshelf` /
/// `equalizer` / `highshelf`), `compressor` (`acompressor`),
/// `limiter` (`alimiter`), `gate` (`agate`), `lowPass` (`lowpass`).
///
/// Deliberately unmappable in a linear `-af` chain — skipped, never
/// faked (16 of the 22 known kinds, plus unknown kinds): `reverb`
/// (core convolution with room/damping/wet/dry has no equivalent
/// tap filter), `delay` (feedback + wet/dry graph, not `adelay`),
/// `noiseReduction`, `deReverb` (spectral processes whose
/// threshold/reduction/focus params mean nothing to
/// `anlmdn`/`afftdn`), `deHum` (notch stack whose `depth` has no
/// ffmpeg param), `deClick` / `deClip` (transient/peak
/// reconstruction worklets), `deEss` (band-split compression needs
/// a split graph, not a chain segment), `brickwallLimiter`
/// (lookahead true-peak limiting; `alimiter` is sample-peak only),
/// `chorus` / `flanger` / `phaser` (core `mix`/`spread`/`stages`
/// params have no counterparts in ffmpeg's chorus/flanger/phaser
/// filters), `distortion` (modal waveshaping with drive/tone/mix),
/// `stereoWidth` (`midGain` has no `stereowidth` counterpart), and
/// `invertPolarity` / `channelMap` (per-channel operations whose
/// result depends on a channel layout this builder does not know).
pub fn audio_fx_filter_chain(state: &AudioRackView) -> Option<String> {
    let segments: Vec<String> = state
        .effects
        .iter()
        .filter(|effect| effect.enabled)
        .filter_map(rack_effect_filter_segment)
        .collect();
    if segments.is_empty() {
        None
    } else {
        Some(segments.join(","))
    }
}

/// [`audio_fx_filter_chain`] for a panel state: builds from its
/// rack (`state.rack`), so call sites holding an
/// [`AudioRackPanelState`] (the inspector's `audio_fx` field) need
/// no conversion. Pure, same mapping and limits.
pub fn audio_fx_filter_chain_for_panel_state(state: &AudioRackPanelState) -> Option<String> {
    audio_fx_filter_chain(&state.rack)
}

// ---------------------------------------------------------------------------
// Rack preset persistence (file-map JSON, atomic temp + rename)
// ---------------------------------------------------------------------------

/// File name of the persisted rack-presets JSON inside the config
/// directory (see [`rack_presets_path`]).
pub const RACK_PRESETS_FILE_NAME: &str = "audio_rack_presets.json";

/// Default location of the persisted rack presets:
/// `crate::settings::config_dir()/audio_rack_presets.json` — the
/// per-user config dir (`$OPENREEL_CONFIG_DIR`, else
/// `%APPDATA%/OpenEditor`, else `$XDG_CONFIG_HOME/OpenEditor`,
/// else `$HOME/.config/OpenEditor`), so rack presets are global
/// to the user, not stored per project. `crate::settings::
/// config_dir` is `pub`, so this resolves exactly like
/// `crate::settings::settings_path` and like
/// `export_dialog::presets_file_path` /
/// `color::color_grade_presets_path`; the directory is not
/// created here — [`save_rack_preset`] creates it.
pub fn rack_presets_path() -> PathBuf {
    crate::settings::config_dir().join(RACK_PRESETS_FILE_NAME)
}

/// Current rack-presets file format version (T3074): saves write
/// the `{version: 2, presets: [...]}` envelope. Version 1 was the
/// bare `name -> rack` object map with no envelope (and, in the
/// reader, a bare list of preset entries is taken as v1 too).
/// Loads refuse a versioned envelope above this version.
pub const RACK_PRESETS_FILE_VERSION: u64 = 2;

/// One named, persisted audio rack preset: a name plus the rack view
/// to restore (see [`save_rack_preset`]).
///
/// Persistence is state-only, like the rest of this module: storing a
/// preset writes [`Self::rack`] (effects, in order, with their params
/// and enabled toggles, per-slot `automation`/`extra`, rack-level
/// `extra`, plus bus volume/pan) to a JSON file; it runs no DSP.
/// Both view types already derive `Serialize`/`Deserialize`, so the
/// rack portion of the file format is their plain serde shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioRackPreset {
    /// Preset name, as stored (trimmed on save; see [`save_rack_preset`]).
    pub name: String,
    /// The persisted rack.
    pub rack: AudioRackView,
}

/// One preset entry from a list-shaped presets file (v1 bare list
/// or the v2 envelope's `presets` array), as a
/// `(trimmed name, rack JSON)` pair. Two entry spellings are
/// accepted: flat (`{name, effects, volume, pan, extra?, ...}` —
/// what the v2 writer emits; the rack is the entry minus `name`)
/// and nested (`{name, rack: {...}}`). The rack value itself is
/// *not* validated here (a bad rack still lists its name; loading
/// it is what reports the bad entry, as in v1). A non-object entry
/// or a missing/blank/non-string `name` is an `Err` naming `path`
/// (a list entry without a name cannot be keyed at all).
fn rack_preset_entry_name_rack(entry: &Value, path: &Path) -> Result<(String, Value), String> {
    let invalid = |detail: &str| {
        format!("invalid audio rack presets in {}: {detail}", path.display())
    };
    let Some(object) = entry.as_object() else {
        return Err(invalid("preset entry must be a JSON object with a \"name\""));
    };
    let Some(name) = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return Err(invalid(
            "preset entry must carry a non-blank string \"name\"",
        ));
    };
    let rack = match object.get("rack") {
        Some(rack) => rack.clone(),
        None => Value::Object(
            object
                .iter()
                .filter(|(key, _)| key.as_str() != "name")
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        ),
    };
    Ok((name.to_string(), rack))
}

/// A list of preset entries (see [`rack_preset_entry_name_rack`])
/// as a `name -> rack JSON` map; a repeated name keeps the last
/// entry, matching the save-overwrite rule.
fn rack_presets_map_from_entries(
    entries: &[Value],
    path: &Path,
) -> Result<BTreeMap<String, Value>, String> {
    let mut map = BTreeMap::new();
    for entry in entries {
        let (name, rack) = rack_preset_entry_name_rack(entry, path)?;
        map.insert(name, rack);
    }
    Ok(map)
}

/// The `presets` payload of a versioned envelope as a map: either
/// the v2 writer's list of entries
/// ([`rack_presets_map_from_entries`]) or a `name -> rack` object
/// (the shape described by the T3041 audit's P3 sketch). Anything
/// else is an `Err` naming `path`.
fn rack_presets_map_from_payload(
    payload: &Value,
    path: &Path,
) -> Result<BTreeMap<String, Value>, String> {
    match payload {
        Value::Array(entries) => rack_presets_map_from_entries(entries, path),
        Value::Object(map) => Ok(map
            .iter()
            .map(|(name, rack)| (name.clone(), rack.clone()))
            .collect()),
        _ => Err(format!(
            "invalid audio rack presets in {}: \"presets\" must be an array of \
             preset entries or an object mapping preset names to audio racks",
            path.display()
        )),
    }
}

/// Read the rack-presets file at `path` as a `name -> rack JSON` map:
/// a missing file (including a missing parent directory) yields an
/// empty map — the first-run state, not an error — while any other
/// read failure or invalid JSON is an `Err` naming `path` (the
/// corrupt file is left in place for the caller to inspect or
/// overwrite). Accepted shapes (T3074):
///
/// - **v2 envelope** `{version: 2, presets: [...]}` (what saves
///   write; a `presets` object map is also read). A numeric
///   `version` of 1 is read the same way.
/// - **v1 bare map** `{name: rack, ...}` — the pre-v2 writer's
///   shape, detected by the absence of a numeric `version` key (a
///   v1 preset literally named `"version"` whose rack value is an
///   object is unaffected).
/// - **v1 bare list** `[{name, ...}, ...]` of preset entries (see
///   [`rack_preset_entry_name_rack`]); an empty list is an empty
///   map.
///
/// A versioned envelope whose numeric `version` exceeds
/// [`RACK_PRESETS_FILE_VERSION`] (or is otherwise unsupported) is an
/// `Err` naming the version and `path` — refusing to guess at a
/// newer format, through the same error path as every other load
/// failure here. Rack entry *values* are not validated beyond the
/// shape extraction above: [`load_rack_preset`] validates the one
/// entry it returns, and [`save_rack_preset`] preserves untouched
/// entries' rack JSON verbatim (the `effects.rs` T1742 /
/// named-export-presets file-map posture).
fn load_rack_presets_map(path: &Path) -> Result<BTreeMap<String, Value>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(BTreeMap::new())
        }
        Err(err) => {
            return Err(format!(
                "failed to read audio rack presets from {}: {err}",
                path.display()
            ))
        }
    };
    let value: Value = serde_json::from_str(&text).map_err(|err| {
        format!(
            "invalid audio rack presets in {}: {err}",
            path.display()
        )
    })?;
    match &value {
        Value::Array(entries) => rack_presets_map_from_entries(entries, path),
        Value::Object(object) => {
            // Envelope detection: a scalar (number, or a string that
            // parses as one) under "version". A non-scalar value
            // there is a v1 preset named "version", not an envelope.
            // `Some(u64::MAX)` marks a scalar version that is no
            // plain unsigned integer (fractional/negative/huge
            // number, unparseable string): it always fails the
            // `> RACK_PRESETS_FILE_VERSION` guard below and is
            // shown verbatim in the refusal.
            let version: Option<u64> = match object.get("version") {
                Some(Value::Number(number)) => {
                    Some(number.as_u64().unwrap_or(u64::MAX))
                }
                Some(Value::String(text)) => {
                    Some(text.trim().parse::<u64>().unwrap_or(u64::MAX))
                }
                _ => None,
            };
            match version {
                Some(found) if found > RACK_PRESETS_FILE_VERSION => {
                    let shown = match object.get("version") {
                        Some(Value::Number(number)) => number.to_string(),
                        Some(Value::String(text)) => text.clone(),
                        _ => found.to_string(),
                    };
                    Err(format!(
                        "unsupported audio rack presets file version {shown} in {} \
                         (current version {RACK_PRESETS_FILE_VERSION})",
                        path.display()
                    ))
                }
                Some(1) | Some(2) => {
                    let Some(payload) = object.get("presets") else {
                        return Err(format!(
                            "invalid audio rack presets in {}: versioned envelope \
                             must carry a \"presets\" payload",
                            path.display()
                        ));
                    };
                    rack_presets_map_from_payload(payload, path)
                }
                // A scalar "version" that is no supported envelope
                // version (0, fractional, unparseable) refuses the
                // load rather than being read as a v1 preset name.
                Some(_) => Err(format!(
                    "unsupported audio rack presets file version {} in {} \
                     (current version {RACK_PRESETS_FILE_VERSION})",
                    object
                        .get("version")
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                    path.display()
                )),
                None => Ok(object
                    .iter()
                    .map(|(name, rack)| (name.clone(), rack.clone()))
                    .collect()),
            }
        }
        _ => Err(format!(
            "invalid audio rack presets in {}: top level must be a JSON object \
             mapping preset names to audio racks, a versioned presets envelope, \
             or a list of preset entries",
            path.display()
        )),
    }
}

/// Write `map` to `path` in preset format v2 (T3074) — the
/// `{version: 2, presets: [...]}` envelope, entries sorted by name
/// (the map's order), each entry flat (`{name, ...rack}`: effects
/// with kind/enabled/params/automation/extra, volume, pan, rack
/// extra). A preserved rack value that is not a JSON object (a
/// hand-edited bad entry no operation touched) keeps the nested
/// `{name, rack}` spelling so its bytes survive verbatim. Pretty
/// JSON, atomically, mirroring `effects::save_user_presets`
/// (T1742): parent directories are created when missing, the write
/// goes to a sibling `.json.tmp` file
/// (`path.with_extension("json.tmp")`) that is then renamed over
/// the destination — with the settings-pattern Windows retry (on a
/// failed rename the destination is removed best-effort and the
/// rename retried once, and if that also fails the temp file is
/// removed and the first error returned) — so an interrupted save
/// cannot leave a half-written presets file at `path`. Failures name
/// `path` and leave any previous file in place.
fn write_rack_presets_map_atomically(
    path: &Path,
    map: &BTreeMap<String, Value>,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "failed to create audio rack presets dir {}: {err}",
                    parent.display()
                )
            })?;
        }
    }
    let mut presets: Vec<Value> = Vec::with_capacity(map.len());
    for (name, rack) in map {
        let mut entry = serde_json::Map::new();
        entry.insert("name".to_string(), Value::String(name.clone()));
        match rack {
            Value::Object(rack_object) => {
                for (key, value) in rack_object {
                    entry.insert(key.clone(), value.clone());
                }
            }
            other => {
                entry.insert("rack".to_string(), other.clone());
            }
        }
        presets.push(Value::Object(entry));
    }
    let mut object = serde_json::Map::new();
    object.insert(
        "version".to_string(),
        Value::Number(RACK_PRESETS_FILE_VERSION.into()),
    );
    object.insert("presets".to_string(), Value::Array(presets));
    let mut json = serde_json::to_string_pretty(&Value::Object(object)).map_err(|err| {
        format!(
            "failed to serialize audio rack presets for {}: {err}",
            path.display()
        )
    })?;
    json.push('\n');
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &json).map_err(|err| {
        format!(
            "failed to write audio rack presets to {}: {err}",
            path.display()
        )
    })?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first_error) => {
            // Windows `rename` refuses to replace an existing file.
            let _ = std::fs::remove_file(path);
            match std::fs::rename(&tmp, path) {
                Ok(()) => Ok(()),
                Err(_) => {
                    let _ = std::fs::remove_file(&tmp);
                    Err(format!(
                        "failed to save audio rack presets to {}: {first_error}",
                        path.display()
                    ))
                }
            }
        }
    }
}

/// Trim a preset `name`, rejecting blank (empty or whitespace-only)
/// names with an `Err` naming `path`. The trimmed name is the stored
/// key / lookup key everywhere in this section.
fn sanitize_rack_preset_name(path: &Path, name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(format!(
            "audio rack preset name must not be blank for {}",
            path.display()
        ));
    }
    Ok(name.to_string())
}

/// Save `rack` under `name` in the rack-presets file at `path`,
/// inserting (or overwriting) that one entry and atomically rewriting
/// the whole file (temp sibling + rename, see
/// `write_rack_presets_map_atomically`; missing parent dirs are
/// created). The file is written in preset format v2
/// ([`RACK_PRESETS_FILE_VERSION`]): a `{version: 2, presets: [...]}`
/// envelope whose entries carry each rack in its plain
/// [`AudioRackView`] serde shape — effects (kind/enabled/params,
/// plus `automation`/`extra` when present), volume/pan, rack
/// `extra` when present — alongside the preset `name`. An existing
/// v1 file is read (see `load_rack_presets_map`) and rewritten as
/// v2, its untouched entries' rack JSON preserved verbatim.
///
/// `name` is trimmed: a blank name is an `Err` and nothing is written,
/// and the trimmed name is the stored key. A missing presets file
/// starts from an empty map; a malformed existing file is an `Err`
/// naming `path` rather than being silently clobbered, and any other
/// entries are preserved verbatim.
pub fn save_rack_preset(path: &Path, name: &str, rack: &AudioRackView) -> Result<(), String> {
    let name = sanitize_rack_preset_name(path, name)?;
    let mut map = load_rack_presets_map(path)?;
    let rack_json = serde_json::to_value(rack).map_err(|err| {
        format!(
            "failed to serialize audio rack preset {name:?} for {}: {err}",
            path.display()
        )
    })?;
    map.insert(name, rack_json);
    write_rack_presets_map_atomically(path, &map)
}

/// Load the rack saved under `name` (trimmed, exactly as
/// [`save_rack_preset`] stores it) from the rack-presets file at
/// `path`, as an [`AudioRackPreset`]. A missing file or a missing
/// name yields `Ok(None)` — no preset by that name yet is a normal
/// first-run state. A blank `name` is an `Err` (see
/// `sanitize_rack_preset_name`). Invalid JSON, an unsupported
/// top-level shape or file `version` (see `load_rack_presets_map`:
/// v1 bare map/list and v2 envelopes load; a numeric version above
/// [`RACK_PRESETS_FILE_VERSION`] refuses with a named error), or an
/// entry that is not a valid [`AudioRackView`] is an `Err` naming
/// `path` (and the preset name, for a bad entry).
///
/// A successfully deserialized entry is hardened by
/// [`sanitize_loaded_rack_preset`] before it is returned (12-slot
/// cap, id dedup, spec-aware param clamp with unknown keys dropped
/// for known kinds, volume/pan clamp, automation finiteness
/// filter — `extra` verbatim; unknown kinds keep their params
/// verbatim), so a hand-edited presets file cannot smuggle dirty
/// values into the panel or the project. The returned rack carries
/// the preset's `automation`/`extra` (T3074), which
/// [`AudioRackView::apply_to_model`] then restores onto the target.
pub fn load_rack_preset(path: &Path, name: &str) -> Result<Option<AudioRackPreset>, String> {
    let name = sanitize_rack_preset_name(path, name)?;
    let map = load_rack_presets_map(path)?;
    let Some(rack_json) = map.get(&name) else {
        return Ok(None);
    };
    let mut rack: AudioRackView =
        serde_json::from_value(rack_json.clone()).map_err(|err| {
            format!(
                "invalid audio rack preset {name:?} in {}: {err}",
                path.display()
            )
        })?;
    sanitize_loaded_rack_preset(&mut rack);
    Ok(Some(AudioRackPreset { name, rack }))
}

/// Sorted names of every preset stored in the rack-presets file at
/// `path`. A missing file yields an empty list; a malformed file is
/// an `Err` naming `path` (see `load_rack_presets_map`). Entry values
/// are not validated — this only lists keys, so a preset whose rack
/// is bad still lists its name (loading it via [`load_rack_preset`]
/// is what reports the bad entry).
pub fn list_rack_presets(path: &Path) -> Result<Vec<String>, String> {
    let map = load_rack_presets_map(path)?;
    let mut names: Vec<String> = map.keys().cloned().collect();
    names.sort();
    Ok(names)
}

/// Delete the rack saved under `name` (trimmed, exactly as
/// [`save_rack_preset`] stores it) from the rack-presets file at
/// `path`, atomically rewriting the file without that entry
/// (temp sibling + rename, see `write_rack_presets_map_atomically`;
/// every other entry is preserved verbatim). Returns `Ok(true)`
/// iff an entry was removed. A missing file or a missing name
/// yields `Ok(false)` and writes nothing — no file is created.
/// A blank `name` is an `Err` (see `sanitize_rack_preset_name`).
/// Invalid JSON or a non-object top level is an `Err` naming
/// `path`, and the file is left in place unmodified.
pub fn delete_rack_preset(path: &Path, name: &str) -> Result<bool, String> {
    let name = sanitize_rack_preset_name(path, name)?;
    let mut map = load_rack_presets_map(path)?;
    if map.remove(&name).is_none() {
        return Ok(false);
    }
    write_rack_presets_map_atomically(path, &map)?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// Panel-state preset operations (the Presets section's actions)
// ---------------------------------------------------------------------------

impl AudioRackPanelState {
    /// Set [`Self::preset_status`] to a success/info `message` and
    /// [`Self::preset_status_kind`] to [`RackPresetStatusKind::Info`]
    /// together, so the Presets section renders it as the small
    /// weak label. The single write path for success outcomes
    /// (e.g. `"Loaded preset {name}"`); prefer it over assigning
    /// the two fields directly.
    pub fn set_preset_status_info(&mut self, message: impl Into<String>) {
        self.preset_status = Some(message.into());
        self.preset_status_kind = RackPresetStatusKind::Info;
    }

    /// Set [`Self::preset_status`] to a failure `message` and
    /// [`Self::preset_status_kind`] to [`RackPresetStatusKind::Error`]
    /// together, so the Presets section renders it in red rather
    /// than as a success. The single write path for failure
    /// outcomes (file errors, not-found and blank-name messages);
    /// prefer it over assigning the two fields directly.
    pub fn set_preset_status_error(&mut self, message: impl Into<String>) {
        self.preset_status = Some(message.into());
        self.preset_status_kind = RackPresetStatusKind::Error;
    }

    /// Clear [`Self::preset_status`] back to `None` and
    /// [`Self::preset_status_kind`] back to the default
    /// [`RackPresetStatusKind::Info`] (meaningless while no status
    /// is shown). Used by the refresh-success arm.
    fn clear_preset_status(&mut self) {
        self.preset_status = None;
        self.preset_status_kind = RackPresetStatusKind::Info;
    }

    /// Refresh [`Self::preset_names`] from the default
    /// rack-presets file ([`rack_presets_path`]), via
    /// [`Self::refresh_presets_from`].
    ///
    /// App follow-up (not wired in this module): the host calls
    /// this once when (re)opening the rack panel, e.g.
    /// `audio_fx.refresh_presets()` before rendering it. The
    /// render path deliberately never calls this itself (that
    /// would hit the filesystem every frame and mutate state on
    /// a no-click render); see the module docs.
    pub fn refresh_presets(&mut self) {
        self.refresh_presets_from(&rack_presets_path());
    }

    /// Path-param core of [`Self::refresh_presets`] (the `*_from`
    /// cores exist because [`rack_presets_path`] is a fixed
    /// per-user config location that tests must not touch; the
    /// explicit-path free functions [`save_rack_preset`] /
    /// [`load_rack_preset`] / [`list_rack_presets`] are the
    /// precedent).
    ///
    /// On `Ok(names)` from [`list_rack_presets`] (a missing file
    /// lists empty): `preset_names` is replaced with the sorted
    /// names and `preset_status` is cleared to `None`, so a stale
    /// earlier error cannot linger after the file becomes
    /// readable again. On `Err`: `preset_names` is cleared to
    /// empty and `preset_status` becomes the error. `rack`,
    /// `preset_name_draft`, the preset fields' kinds and
    /// `add_menu_open` are never touched.
    pub fn refresh_presets_from(&mut self, path: &Path) {
        match list_rack_presets(path) {
            Ok(names) => {
                self.preset_names = names;
                self.clear_preset_status();
            }
            Err(err) => {
                self.preset_names.clear();
                self.set_preset_status_error(err);
            }
        }
    }

    /// Load the rack preset `name` from the default rack-presets
    /// file ([`rack_presets_path`]) into [`Self::rack`], via
    /// [`Self::apply_rack_preset_from`]. Returns `true` iff a
    /// preset by that (trimmed) name was loaded.
    pub fn apply_rack_preset(&mut self, name: &str) -> bool {
        self.apply_rack_preset_from(&rack_presets_path(), name)
    }

    /// Path-param core of [`Self::apply_rack_preset`], over
    /// [`load_rack_preset`] at `path` (see
    /// [`Self::refresh_presets_from`] for why the cores take the
    /// path).
    ///
    /// `name` is trimmed (the stored key is trimmed, as in
    /// [`save_rack_preset`]) and that trimmed name is the one
    /// interpolated into the status strings below. On
    /// `Ok(Some(preset))`: only `rack` is replaced,
    /// `preset_name_draft` becomes the preset's stored name (so
    /// the Presets list highlights it), and `preset_status`
    /// becomes exactly `"Loaded preset {name}"`. On `Ok(None)`
    /// (missing file or missing name): `preset_status` becomes
    /// exactly `"Preset not found: {name}"`. On `Err` (blank
    /// name, malformed file, or a bad entry): `preset_status`
    /// becomes the error. Both failure arms return `false` and
    /// leave `rack` (and `preset_name_draft`) untouched, as do
    /// all arms leave `preset_names` and `add_menu_open`
    /// untouched.
    pub fn apply_rack_preset_from(&mut self, path: &Path, name: &str) -> bool {
        let name = name.trim();
        match load_rack_preset(path, name) {
            Ok(Some(preset)) => {
                self.preset_name_draft = preset.name.clone();
                self.rack = preset.rack;
                self.set_preset_status_info(format!("Loaded preset {name}"));
                true
            }
            Ok(None) => {
                self.set_preset_status_error(format!("Preset not found: {name}"));
                false
            }
            Err(err) => {
                self.set_preset_status_error(err);
                false
            }
        }
    }

    /// Save the current [`Self::rack`] under `name` in the default
    /// rack-presets file ([`rack_presets_path`]), via
    /// [`Self::save_current_preset_to`]. Returns `true` iff the
    /// preset was written (and the preset list refreshed).
    pub fn save_current_preset(&mut self, name: &str) -> bool {
        self.save_current_preset_to(&rack_presets_path(), name)
    }

    /// Path-param core of [`Self::save_current_preset`], over
    /// [`save_rack_preset`] at `path` (see
    /// [`Self::refresh_presets_from`] for why the cores take the
    /// path).
    ///
    /// `name` is trimmed and the trimmed name is both the stored
    /// key (handled inside [`save_rack_preset`]) and the name
    /// interpolated into the success status. A blank (empty or
    /// whitespace-only) trimmed name returns `false` with
    /// `preset_status` exactly `"Preset name must not be empty"`
    /// (distinct from the free function's own blank-name error
    /// string, which this core intercepts before any file
    /// access) and writes nothing. On `Err` from the save (e.g.
    /// a malformed existing presets file, which is never
    /// clobbered): `preset_status` becomes the error,
    /// `preset_names` is left untouched, and the result is
    /// `false`. On `Ok`: [`Self::refresh_presets_from`]
    /// repopulates `preset_names` from the just-written file,
    /// then `preset_status` becomes exactly
    /// `"Saved preset {name}"` (set after the refresh, whose
    /// success arm would otherwise clear it) and the result is
    /// `true`. `rack` and `preset_name_draft` are never modified
    /// (clearing the draft after a save is the render's choice,
    /// mirroring `export_dialog`).
    pub fn save_current_preset_to(&mut self, path: &Path, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            self.set_preset_status_error("Preset name must not be empty");
            return false;
        }
        match save_rack_preset(path, name, &self.rack) {
            Ok(()) => {
                self.refresh_presets_from(path);
                self.set_preset_status_info(format!("Saved preset {name}"));
                true
            }
            Err(err) => {
                self.set_preset_status_error(err);
                false
            }
        }
    }

    /// Delete the rack preset `name` from the default
    /// rack-presets file ([`rack_presets_path`]), via
    /// [`Self::delete_preset_from`]. Returns `true` iff a preset
    /// by that (trimmed) name was removed (and the preset list
    /// refreshed).
    pub fn delete_preset(&mut self, name: &str) -> bool {
        self.delete_preset_from(&rack_presets_path(), name)
    }

    /// Path-param core of [`Self::delete_preset`], over
    /// [`delete_rack_preset`] at `path` (see
    /// [`Self::refresh_presets_from`] for why the cores take the
    /// path).
    ///
    /// `name` is trimmed and the trimmed name is the one
    /// interpolated into the status strings below. A blank
    /// (empty or whitespace-only) trimmed name returns `false`
    /// with `preset_status` exactly `"Preset name must not be
    /// empty"` and writes nothing. On `Ok(true)`:
    /// [`Self::refresh_presets_from`] repopulates
    /// `preset_names` from the just-written file, a
    /// `preset_name_draft` naming the deleted preset is cleared,
    /// `preset_status` becomes exactly
    /// `"Deleted preset {name}"` (set after the refresh), and the
    /// result is `true`. On `Ok(false)` (missing file or missing
    /// name): `preset_status` becomes exactly
    /// `"Preset not found: {name}"`, the list is left untouched,
    /// and the result is `false`. On `Err` (malformed file):
    /// `preset_status` becomes the error, the list is left
    /// untouched, and the result is `false`. The current `rack`
    /// is never modified — deleting a preset does not unload the
    /// chain being edited.
    pub fn delete_preset_from(&mut self, path: &Path, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            self.set_preset_status_error("Preset name must not be empty");
            return false;
        }
        match delete_rack_preset(path, name) {
            Ok(true) => {
                self.refresh_presets_from(path);
                if self.preset_name_draft.trim() == name {
                    self.preset_name_draft.clear();
                }
                self.set_preset_status_info(format!("Deleted preset {name}"));
                true
            }
            Ok(false) => {
                self.set_preset_status_error(format!("Preset not found: {name}"));
                false
            }
            Err(err) => {
                self.set_preset_status_error(err);
                false
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Panel rendering (state only — see module docs)
// ---------------------------------------------------------------------------

/// Render one effect row: enabled checkbox, display name, raw kind
/// in parentheses, and a Bypass toggle (highlighted while bypassed).
/// Both controls drive the same underlying toggle
/// (`enabled` / `!bypassed`), so they always agree. When the effect
/// is enabled, the row expands to the kind's param editors
/// ([`render_audio_rack_effect_params`]); a bypassed row shows no
/// controls and its params are preserved untouched. Mutates
/// `effect` in place; no side effects.
pub fn render_audio_rack_effect_row(ui: &mut Ui, effect: &mut AudioRackEffectView) {
    ui.horizontal(|ui| {
        let mut enabled = effect.enabled;
        if ui
            .checkbox(&mut enabled, "Enabled")
            .on_hover_text("Enable this effect (uncheck to bypass)")
            .changed()
        {
            effect.set_enabled(enabled);
        }
        ui.label(effect.name());
        ui.label(format!("({})", effect.kind));
        let bypassed = effect.is_bypassed();
        if ui
            .selectable_label(bypassed, "Bypass")
            .on_hover_text("Bypass this effect (keeps the slot and its params)")
            .clicked()
        {
            effect.toggle_bypass();
        }
    });
    if effect.enabled {
        render_audio_rack_effect_params(ui, effect);
    }
}

/// Render the param editors under an (enabled) effect row: for
/// repair kinds first the factory-preset picker (see
/// [`rack_repair_presets`]; a combo acting as an action — choosing
/// a preset partial-merges it via
/// [`AudioRackEffectView::apply_repair_preset_by_id`], the combo
/// itself holds no selected state, mirroring web's reset-to-empty
/// Select in `RepairEffectEditor.tsx:93-114`), then one control
/// per numeric spec in [`rack_effect_param_specs`] for the kind,
/// in web definition order, plus the kind's string param when it
/// has one (`noiseReduction.focus` combo, compressor `keySource`
/// text field). A bypassed slot renders nothing here — picker and
/// editors alike stay hidden, matching the row's enabled-only
/// expansion (the web picker remains usable while bypassed; that
/// divergence is deliberate, per the T3041 audit). Unknown kinds
/// render nothing — no spec is invented for them and their params
/// stay verbatim. Writes happen only on an actual edit (a
/// no-click render mutates nothing, so sparse stored params are
/// not backfilled with defaults here). Mutates `effect` in place;
/// no side effects beyond the edited params.
pub fn render_audio_rack_effect_params(ui: &mut Ui, effect: &mut AudioRackEffectView) {
    let Some(kind) = effect.known_kind() else {
        return;
    };
    if !effect.enabled {
        return;
    }
    let repair_presets = rack_repair_presets(kind);
    if !repair_presets.is_empty() {
        // Capture-then-apply like the focus combo below: the
        // click is recorded in a local and merged after the combo
        // closes, so a no-click frame stores nothing.
        let mut chosen_id: Option<String> = None;
        ui.horizontal(|ui| {
            ui.label("Presets");
            egui::ComboBox::from_id_salt(format!(
                "audio-rack-repair-presets-{}",
                effect.id
            ))
            .selected_text("Presets")
            .show_ui(ui, |ui| {
                for preset in repair_presets {
                    if ui
                        .selectable_label(false, preset.label)
                        .on_hover_text(format!("{} presets", kind.label()))
                        .clicked()
                    {
                        chosen_id = Some(preset.id.to_string());
                    }
                }
            });
        });
        if let Some(id) = chosen_id {
            effect.apply_repair_preset_by_id(&id);
        }
    }
    for spec in rack_effect_param_specs(kind) {
        render_rack_param_control(ui, effect, spec);
    }
    match kind {
        AudioRackEffectKind::NoiseReduction => {
            // String select: combo over the web focus options. The
            // displayed value is the sanitized focus (invalid/absent
            // shows the default); only a click writes via
            // `set_noise_focus`, so a no-click frame stores nothing.
            let mut focus = effect.noise_focus().to_string();
            let mut clicked = false;
            ui.horizontal(|ui| {
                ui.label("Focus");
                egui::ComboBox::from_id_salt(format!(
                    "audio-rack-focus-{}",
                    effect.id
                ))
                .selected_text(effect.noise_focus())
                .show_ui(ui, |ui| {
                    for option in NOISE_REDUCTION_FOCUS_OPTIONS {
                        if ui
                            .selectable_value(&mut focus, option.to_string(), option)
                            .clicked()
                        {
                            clicked = true;
                        }
                    }
                });
            });
            if clicked {
                effect.set_noise_focus(&focus);
            }
        }
        AudioRackEffectKind::Compressor => {
            // Text param: the draft is stored per keystroke via
            // `set_param_text` (empty = unkeyed, entry removed);
            // `key_source()` applies the web validation on read, so
            // a half-typed key is not yet a sidechain key.
            ui.horizontal(|ui| {
                ui.label("Key source");
                let mut text = effect.param_text(KEY_SOURCE_PARAM);
                let response = ui.add(
                    TextEdit::singleline(&mut text)
                        .hint_text("track:<id> or bus:<id>"),
                );
                let changed = response.changed();
                response.on_hover_text(
                    "Sidechain key source — detects on that track/bus \
                     instead of its own signal (empty = unkeyed)",
                );
                if changed {
                    effect.set_param_text(KEY_SOURCE_PARAM, &text);
                }
            });
        }
        _ => {}
    }
}

/// Render the single control for one numeric param `spec` of
/// `effect` (the expanded-row editor for that param): a checkbox
/// for `toggle` specs, a combo box for `options` specs, and a
/// [`egui::DragValue`] over `min..=max` at the spec `step` (unit as
/// suffix) for plain slider/number specs. The current value is the
/// sanitized read ([`AudioRackEffectView::param_f64`]); an edit
/// writes back through the sanitizing setter only, so a no-click
/// frame mutates nothing. Mutates `effect` in place on edit only.
pub fn render_rack_param_control(
    ui: &mut Ui,
    effect: &mut AudioRackEffectView,
    spec: &RackParamSpec,
) {
    if spec.toggle {
        let mut on = effect.param_bool(spec);
        if ui
            .checkbox(&mut on, spec.label)
            .on_hover_text(format!(
                "{} ({})",
                spec.key, effect.kind
            ))
            .changed()
        {
            effect.set_param_bool(spec, on);
        }
        return;
    }
    if spec.is_select() {
        let index = effect.param_index(spec);
        let mut picked = index;
        let mut clicked = false;
        ui.horizontal(|ui| {
            ui.label(spec.label);
            egui::ComboBox::from_id_salt(format!(
                "audio-rack-param-{}-{}",
                effect.id, spec.key
            ))
            .selected_text(
                spec.options.get(index).copied().unwrap_or_default(),
            )
            .show_ui(ui, |ui| {
                for (i, label) in spec.options.iter().enumerate() {
                    if ui.selectable_value(&mut picked, i, *label).clicked() {
                        clicked = true;
                    }
                }
            });
        });
        if clicked && picked != index {
            effect.set_param_index(spec, picked);
        }
        return;
    }
    ui.horizontal(|ui| {
        ui.label(spec.label);
        let mut value = effect.param_f64(spec);
        let response = ui.add(
            egui::DragValue::new(&mut value)
                .range(spec.min..=spec.max)
                .speed(spec.step)
                .suffix(spec.unit),
        );
        let changed = response.changed();
        response.on_hover_text(format!("{} ({})", spec.key, effect.kind));
        if changed {
            effect.set_param_f64(spec, value);
        }
    });
}

/// Render the audio rack panel into an existing `ui`: the
/// state-only note, one row per effect (`No effects` when empty;
/// enabled rows expand to their param editors — see
/// [`render_audio_rack_effect_row`]),
/// stored volume/pan when the model carries them, the add-effect
/// menu — an `Add effect` button toggling a list of every known
/// kind (label + wire string); choosing one appends an enabled
/// effect and closes the menu (the add button is disabled at
/// [`MAX_RACK_EFFECTS`]) — and the Presets section (below).
/// Mutates `state` in place (state only, no DSP, no project
/// wiring; preset saves touch only the presets file at
/// [`rack_presets_path`]).
///
/// Presets section: a `Presets` label, one row per cached
/// [`AudioRackPanelState::preset_names`] entry (mirroring
/// `effects::render_effects_panel`'s picker: a selectable name,
/// highlighted while it matches the name draft, plus a `Delete`
/// button), a `No saved presets yet` label when the list is
/// empty, then the name field + `Save preset` button row
/// (mirroring `export_dialog::render_presets_section`). Clicks
/// are captured in locals during the rows and applied afterwards
/// ([`AudioRackPanelState::apply_rack_preset`] /
/// [`AudioRackPanelState::delete_preset`] /
/// [`AudioRackPanelState::save_current_preset`], which therefore
/// hit [`rack_presets_path`] with their default-path cores), and
/// the latest [`AudioRackPanelState::preset_status`] shows below
/// as a small weak label (`Info`) or in red (`Error`). This
/// section never refreshes the list itself (no per-frame
/// filesystem access, and a no-click render mutates nothing):
/// the host populates `preset_names` with
/// [`AudioRackPanelState::refresh_presets`] on open (see the
/// module docs). While [`AudioRackPanelState::multi_clip_mode`]
/// is set (host-marked multi-selection, where write-back is
/// skipped), the whole section is replaced by
/// [`MULTI_CLIP_PRESETS_REASON`]; a preset also carries the rack's
/// `volume`/`pan` and (format v2, T3074) per-slot
/// automation/`extra` plus rack-level `extra` on load (see the
/// module docs).
///
/// No heading is rendered here: the host supplies one (the
/// inspector's "Audio effects" collapsing section and the mixer
/// window's master-rack collapsing section are the compiled
/// callers; a standalone host adds its own `ui.heading` before
/// calling, per the module docs). Volume/pan below are
/// read-only labels of the rack's stored `volume`/`pan`, distinct
/// from the inspector Audio section's editable clip volume/pan.
pub fn render_audio_rack_panel(ui: &mut Ui, state: &mut AudioRackPanelState) {
    ui.label(STATE_ONLY_NOTE);
    ui.separator();

    if state.rack.is_empty() {
        ui.label("No effects");
    } else {
        for effect in &mut state.rack.effects {
            render_audio_rack_effect_row(ui, effect);
        }
    }

    if let Some(volume) = state.rack.volume {
        ui.label(format!("Volume: {volume}"));
    }
    if let Some(pan) = state.rack.pan {
        ui.label(format!("Pan: {pan}"));
    }

    ui.add_space(4.0);
    let can_add = !state.rack.is_full();
    if ui
        .add_enabled(can_add, Button::new("Add effect"))
        .on_hover_text("Add an effect from the known rack kinds")
        .clicked()
    {
        state.toggle_add_menu();
    }

    if state.add_menu_open {
        if state.rack.is_full() {
            state.close_add_menu();
        } else {
            // Collect the click and apply it after the list closes
            // so no borrow is held across the closure-free loop.
            let mut chosen: Option<AudioRackEffectKind> = None;
            for kind in AudioRackEffectKind::ALL.iter() {
                let label = format!("{} ({})", kind.label(), kind.as_str());
                if ui.button(label).clicked() {
                    chosen = Some(*kind);
                }
            }
            if let Some(kind) = chosen {
                // Closes the menu on success (menu-state rule).
                state.add_effect(kind);
            }
        }
    }

    // Presets section (see the doc comment): cached names only —
    // no filesystem access here; clicks are captured in locals
    // and applied after the rows, like the add-effect menu
    // above and `effects::render_effects_panel`'s picker. Gated
    // off in multi-clip mode (host-set `multi_clip_mode`): there
    // the host skips write-back, so these controls would be inert.
    ui.add_space(4.0);
    ui.label("Presets");
    if state.multi_clip_mode {
        ui.label(
            RichText::new(MULTI_CLIP_PRESETS_REASON)
                .small()
                .weak(),
        );
    } else {
        let mut chosen_preset: Option<String> = None;
        let mut delete_preset: Option<String> = None;
        for name in &state.preset_names {
            ui.horizontal(|ui| {
                let is_draft = state.preset_name_draft.trim() == name.as_str();
                if ui
                    .selectable_label(is_draft, name.as_str())
                    .on_hover_text(
                        "Load this preset (replaces the current chain, \
                         including its saved volume/pan)",
                    )
                    .clicked()
                {
                    chosen_preset = Some(name.clone());
                }
                if ui
                    .button("Delete")
                    .on_hover_text("Delete this preset (the current chain is kept)")
                    .clicked()
                {
                    delete_preset = Some(name.clone());
                }
            });
        }
        if state.preset_names.is_empty() {
            ui.label(RichText::new("No saved presets yet").small().weak());
        }
        let mut save_clicked = false;
        ui.horizontal(|ui| {
            let draft_response = ui.add(
                TextEdit::singleline(&mut state.preset_name_draft).hint_text("Preset name"),
            );
            draft_response.on_hover_text(
                "Name under which the current chain is saved \
                 (overwrites a preset with the same name; volume/pan \
                 and per-slot automation/extra included)",
            );
            if ui
                .button("Save preset")
                .on_hover_text("Save the current chain under the typed name")
                .clicked()
            {
                save_clicked = true;
            }
        });
        if let Some(name) = chosen_preset {
            state.apply_rack_preset(&name);
        }
        if let Some(name) = delete_preset {
            state.delete_preset(&name);
        }
        if save_clicked {
            // Clone the draft first: `save_current_preset` mutably
            // borrows the whole state, so it cannot take a reference
            // to the draft field as its argument in the same call.
            let draft = state.preset_name_draft.clone();
            state.save_current_preset(&draft);
        }
        if let Some(status) = &state.preset_status {
            match state.preset_status_kind {
                RackPresetStatusKind::Info => {
                    ui.label(RichText::new(status.as_str()).small().weak());
                }
                RackPresetStatusKind::Error => {
                    ui.label(
                        RichText::new(status.as_str())
                            .small()
                            .color(egui::Color32::LIGHT_RED),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `AudioRackEffectType` from `packages/core/src/types/timeline.ts`
    /// (lines 103-125), in `AUDIO_RACK_EFFECT_TYPES` order — the wire
    /// strings the kinds must match.
    const CORE_EFFECT_TYPES: [&str; 22] = [
        "gain",
        "eq",
        "compressor",
        "limiter",
        "reverb",
        "delay",
        "noiseReduction",
        "deHum",
        "deClick",
        "deClip",
        "deEss",
        "deReverb",
        "gate",
        "brickwallLimiter",
        "lowPass",
        "chorus",
        "flanger",
        "phaser",
        "distortion",
        "stereoWidth",
        "invertPolarity",
        "channelMap",
    ];

    /// Core `label` fields aligned with [`CORE_EFFECT_TYPES`]
    /// (`track-audio-rack.ts` built-ins, `repair-definitions.ts`,
    /// `creative-fx-definitions.ts`).
    const CORE_EFFECT_LABELS: [&str; 22] = [
        "Gain",
        "Parametric EQ",
        "Compressor",
        "Limiter",
        "Reverb",
        "Delay",
        "Noise Reduction",
        "DeHum",
        "DeClick",
        "DeClip",
        "DeEss",
        "DeReverb",
        "Gate",
        "Brickwall Limiter",
        "Low-Pass Filter",
        "Chorus",
        "Flanger",
        "Phaser",
        "Distortion",
        "Stereo Width",
        "Invert Polarity",
        "Channel Swap / Mono",
    ];

    fn model_effect(id: &str, kind: &str, bypassed: bool) -> model::AudioRackEffect {
        model::AudioRackEffect {
            id: id.to_string(),
            effect_type: kind.to_string(),
            params: BTreeMap::from([("gainDb".to_string(), serde_json::json!(3))]),
            bypassed,
            automation: None,
            extra: BTreeMap::new(),
        }
    }

    fn model_rack() -> model::AudioRack {
        model::AudioRack {
            effects: vec![
                model_effect("fx-eq", "eq", false),
                model_effect("fx-comp", "compressor", true),
            ],
            volume: Some(1.25),
            pan: Some(-0.5),
            extra: BTreeMap::from([("vendor".to_string(), serde_json::json!("keep"))]),
        }
    }

    // --- known kinds -------------------------------------------------------

    #[test]
    fn kind_wire_strings_and_labels_match_core() {
        assert_eq!(AudioRackEffectKind::ALL.len(), 22);
        assert_eq!(KNOWN_EFFECT_KINDS.len(), 22);
        let wires: Vec<&str> = AudioRackEffectKind::ALL.iter().map(|k| k.as_str()).collect();
        assert_eq!(wires.as_slice(), CORE_EFFECT_TYPES.as_slice());
        let labels: Vec<&str> = AudioRackEffectKind::ALL.iter().map(|k| k.label()).collect();
        assert_eq!(labels.as_slice(), CORE_EFFECT_LABELS.as_slice());

        // The kinds named in the spec/sources, spot-checked.
        assert_eq!(AudioRackEffectKind::Eq.as_str(), "eq");
        assert_eq!(AudioRackEffectKind::Eq.label(), "Parametric EQ");
        assert_eq!(AudioRackEffectKind::NoiseReduction.as_str(), "noiseReduction");
        assert_eq!(AudioRackEffectKind::BrickwallLimiter.as_str(), "brickwallLimiter");
        assert_eq!(AudioRackEffectKind::ChannelMap.as_str(), "channelMap");
        assert_eq!(AudioRackEffectKind::ChannelMap.label(), "Channel Swap / Mono");

        // Round-trip every kind through its wire string + helpers.
        for kind in AudioRackEffectKind::ALL.iter().copied() {
            assert_eq!(AudioRackEffectKind::from_wire_str(kind.as_str()), Some(kind));
            assert_eq!(kind.wire_str(), kind.as_str());
            assert_eq!(kind.to_string(), kind.as_str());
            assert!(is_known_effect_kind(kind.as_str()), "{kind:?}");
            assert_eq!(effect_kind_label(kind.as_str()), kind.label());
            assert!(!kind.label().is_empty(), "{kind:?}");
            assert_eq!(kind.as_str().parse::<AudioRackEffectKind>(), Ok(kind));
        }

        // Serde uses the same wire strings.
        assert_eq!(
            serde_json::to_string(&AudioRackEffectKind::DeHum).unwrap(),
            "\"deHum\""
        );
        assert_eq!(
            serde_json::from_str::<AudioRackEffectKind>("\"stereoWidth\"").unwrap(),
            AudioRackEffectKind::StereoWidth
        );
        assert_eq!(AudioRackEffectKind::default(), AudioRackEffectKind::Gain);
    }

    #[test]
    fn kind_parsing_rejects_unknown_spellings() {
        // Exact and case-sensitive; near-misses are unknown kinds.
        assert_eq!(AudioRackEffectKind::from_wire_str("EQ"), None);
        assert_eq!(AudioRackEffectKind::from_wire_str("noise-reduction"), None);
        assert_eq!(AudioRackEffectKind::from_wire_str(""), None);
        assert_eq!(AudioRackEffectKind::from_wire_str("eq "), None);
        assert!(!is_known_effect_kind("futureFx"));
        // Unknown kinds fall back to the raw string as their name.
        assert_eq!(effect_kind_label("futureFx"), "futureFx");
        assert_eq!("futureFx".parse::<AudioRackEffectKind>(), Err(()));
    }

    // --- effect view converters -------------------------------------------

    #[test]
    fn effect_from_model_maps_enabled_as_not_bypassed() {
        let model = model_effect("fx-1", "eq", false);
        let view = AudioRackEffectView::from_model(&model);
        assert_eq!(view.id, "fx-1");
        assert_eq!(view.kind, "eq");
        assert!(view.enabled);
        assert!(!view.is_bypassed());
        assert!(!view.bypassed());
        assert_eq!(view.params, model.params);
        assert_eq!(view.known_kind(), Some(AudioRackEffectKind::Eq));
        assert!(view.is_known());
        assert_eq!(view.name(), "Parametric EQ");
        assert_eq!(view.display_name(), "Parametric EQ");

        // Bypassed in the model is disabled in the view, same slot.
        let bypassed_view = AudioRackEffectView::from_model(&model_effect("fx-2", "reverb", true));
        assert!(!bypassed_view.enabled);
        assert!(bypassed_view.is_bypassed());
        assert_eq!(bypassed_view.name(), "Reverb");

        // From-trait forms agree with from_model.
        assert_eq!(AudioRackEffectView::from(&model), view);
        assert_eq!(AudioRackEffectView::from(model.clone()), view);
    }

    #[test]
    fn effect_unknown_kind_preserves_raw_string_and_round_trips() {
        let model = model_effect("fx-x", "futureFx", true);
        let view = AudioRackEffectView::from_model(&model);
        assert_eq!(view.kind, "futureFx");
        assert_eq!(view.known_kind(), None);
        assert!(!view.is_known());
        assert_eq!(view.name(), "futureFx", "no invented label");

        let restored = view.to_model();
        assert_eq!(restored.effect_type, "futureFx", "open union preserved");
        assert!(restored.bypassed);
        assert_eq!(restored.params, model.params);
        // Fresh-effect semantics: the view carries no
        // automation/extra, so none are minted (T3074).
        assert_eq!(restored.automation, None);
        assert!(restored.extra.is_empty());
        assert_eq!(model::AudioRackEffect::from(&view), restored);
        assert_eq!(model::AudioRackEffect::from(view.clone()), restored);
    }

    #[test]
    fn effect_apply_to_model_preserves_automation_and_extra() {
        let mut model = model_effect("fx-1", "gain", false);
        model.automation = Some(BTreeMap::from([(
            "gainDb".to_string(),
            vec![model::AutomationPoint {
                time: 1.5,
                value: 6.0,
                extra: BTreeMap::new(),
            }],
        )]));
        model.extra = BTreeMap::from([("note".to_string(), serde_json::json!("keep me"))]);

        let mut view = AudioRackEffectView::from_model(&model);
        // Unedited round trip is exact.
        assert_eq!(view.apply_to_model(&model), model);

        // Editing enabled flips only the bypassed flag in the model.
        view.toggle_enabled();
        let applied = view.apply_to_model(&model);
        assert!(applied.bypassed);
        assert_eq!(applied.id, model.id);
        assert_eq!(applied.effect_type, model.effect_type);
        assert_eq!(applied.params, model.params);
        assert_eq!(applied.automation, model.automation);
        assert_eq!(applied.extra, model.extra);

        // Wire spelling: type/bypassed keys as in the project file.
        let json = serde_json::to_string(&applied).unwrap();
        assert!(json.contains("\"type\":\"gain\""), "{json}");
        assert!(json.contains("\"bypassed\":true"), "{json}");
    }

    #[test]
    fn effect_enable_toggle_helpers_stay_consistent() {
        let mut view = AudioRackEffectView::new("fx-1", "chorus", true, BTreeMap::new());
        assert!(view.enabled && !view.is_bypassed());

        view.toggle_enabled();
        assert!(!view.enabled && view.is_bypassed());
        assert!(view.to_model().bypassed);
        assert_eq!(view.to_model().effect_type, "chorus");

        // toggle_bypass is the same flip, named for the bypass control.
        view.toggle_bypass();
        assert!(view.enabled && !view.is_bypassed());
        assert!(!view.to_model().bypassed);

        view.set_bypassed(true);
        assert!(!view.enabled);
        view.set_enabled(true);
        assert!(!view.is_bypassed());
        view.set_enabled(false);
        assert!(view.is_bypassed());
        assert_eq!(view.name(), "Chorus");
    }

    // --- rack view converters ---------------------------------------------

    #[test]
    fn rack_view_converter_round_trips_in_order() {
        let model = model_rack();
        let view = AudioRackView::from_model(&model);
        assert_eq!(view.len(), 2);
        assert!(!view.is_empty());
        assert_eq!(view.volume, Some(1.25));
        assert_eq!(view.pan, Some(-0.5));
        assert_eq!(view.effects[0].kind, "eq");
        assert!(view.effects[0].enabled);
        assert_eq!(view.effects[1].kind, "compressor");
        assert!(view.effects[1].is_bypassed());
        assert_eq!(view.enabled_count(), 1);
        assert_eq!(view.bypassed_count(), 1);

        // Unedited apply round trip is exact, rack extra included.
        assert_eq!(view.apply_to_model(&model), model);
        assert_eq!(rack_view_from_model(&model), view);
        assert_eq!(AudioRackView::from(&model), view);
        assert_eq!(AudioRackView::from(model.clone()), view);

        // Fresh to_model carries the view's own extras (T3074:
        // from_model captured them, so they are no longer dropped)
        // but keeps the converted data.
        let fresh = view.to_model();
        assert_eq!(fresh.extra, model.extra);
        assert_eq!(fresh.effects.len(), 2);
        assert_eq!(fresh.effects[1].effect_type, "compressor");
        assert!(fresh.effects[1].bypassed);
        assert_eq!(fresh.volume, Some(1.25));
        assert_eq!(fresh.pan, Some(-0.5));
        assert_eq!(model::AudioRack::from(&view), fresh);
        assert_eq!(model::AudioRack::from(view), fresh);
    }

    #[test]
    fn rack_view_toggle_remove_and_bounds() {
        let mut view = AudioRackView::from_model(&model_rack());

        assert!(view.toggle_effect_enabled(0), "in bounds flips");
        assert!(!view.effects[0].enabled);
        assert!(view.effects[0].is_bypassed());
        assert!(view.to_model().effects[0].bypassed);
        assert_eq!(view.enabled_count(), 0);

        assert!(!view.toggle_effect_enabled(99), "out of bounds: no flip");
        assert!(!view.set_effect_enabled(99, true));
        assert!(view.set_effect_enabled(1, true));
        assert!(view.effects[1].enabled);
        assert_eq!(view.enabled_count(), 1);
        assert_eq!(view.bypassed_count(), 1);

        let removed = view.remove_effect(0).expect("slot 0 exists");
        assert_eq!(removed.id, "fx-eq");
        assert_eq!(view.len(), 1);
        assert_eq!(view.remove_effect(5), None);
        assert_eq!(view.len(), 1, "failed remove changes nothing");
    }

    #[test]
    fn rack_view_defaults_are_empty() {
        let view = AudioRackView::default();
        assert!(view.is_empty());
        assert_eq!(view.len(), 0);
        assert_eq!(view.enabled_count(), 0);
        assert_eq!(view.bypassed_count(), 0);
        assert!(!view.is_full());
        assert_eq!(view.volume, None);
        assert_eq!(view.pan, None);
    }

    #[test]
    fn rack_count_and_bypass_helpers_match_fixture() {
        // Empty rack: no slots, and bypassed (enabled == 0 includes empty).
        let empty = AudioRackView::default();
        assert_eq!(rack_effect_count(&empty), 0);
        assert_eq!(rack_enabled_effect_count(&empty), 0);
        assert!(rack_is_bypassed(&empty), "empty rack counts as bypassed");

        // model_rack fixture: fx-eq enabled, fx-comp bypassed.
        let view = AudioRackView::from_model(&model_rack());
        assert_eq!(rack_effect_count(&view), 2);
        assert_eq!(rack_effect_count(&view), view.len());
        assert_eq!(rack_enabled_effect_count(&view), 1);
        assert_eq!(rack_enabled_effect_count(&view), view.enabled_count());
        assert!(!rack_is_bypassed(&view));

        // Every slot disabled -> bypassed, total unchanged.
        let mut all_bypassed = view.clone();
        assert!(all_bypassed.set_effect_enabled(0, false));
        assert_eq!(rack_effect_count(&all_bypassed), 2);
        assert_eq!(rack_enabled_effect_count(&all_bypassed), 0);
        assert!(rack_is_bypassed(&all_bypassed));

        // Every slot enabled -> not bypassed.
        let mut all_enabled = view;
        assert!(all_enabled.set_effect_enabled(1, true));
        assert_eq!(rack_effect_count(&all_enabled), 2);
        assert_eq!(rack_enabled_effect_count(&all_enabled), 2);
        assert!(!rack_is_bypassed(&all_enabled));
    }

    // --- master bus volume (linear / dB) -------------------------------------

    fn rack_with_volume(volume: Option<f64>) -> AudioRackView {
        AudioRackView {
            effects: Vec::new(),
            volume,
            pan: None,
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn rack_master_volume_none_is_unity_and_stored_value_passes_through() {
        // None: unity in both forms.
        let none = rack_with_volume(None);
        assert_eq!(rack_master_volume_linear(&none), 1.0);
        assert_eq!(rack_master_volume_db(&none), 0.0);
        // The default (empty) rack carries no volume either.
        assert_eq!(rack_master_volume_linear(&AudioRackView::default()), 1.0);
        assert_eq!(rack_master_volume_db(&AudioRackView::default()), 0.0);

        // Some(v) is returned exactly as stored by the linear form.
        for volume in [0.0, 0.5, 1.0, 1.25, 4.0, -1.0] {
            let rack = rack_with_volume(Some(volume));
            assert_eq!(rack_master_volume_linear(&rack), volume, "volume {volume}");
        }
        // The model_rack fixture (volume Some(1.25)) agrees.
        let view = AudioRackView::from_model(&model_rack());
        assert_eq!(rack_master_volume_linear(&view), 1.25);
    }

    #[test]
    fn rack_master_volume_db_converts_linear_values() {
        // Unity and the model_rack fixture value.
        assert_eq!(rack_master_volume_db(&rack_with_volume(Some(1.0))), 0.0);
        let fixture_db = rack_master_volume_db(&rack_with_volume(Some(1.25)));
        assert!((fixture_db - 1.938_200_3).abs() < 1e-6, "{fixture_db}");

        // 20 * log10(v): doubling is ~+6.0206 dB, halving its negation.
        let doubled = rack_master_volume_db(&rack_with_volume(Some(2.0)));
        assert!((doubled - 6.020_6).abs() < 1e-4, "{doubled}");
        let halved = rack_master_volume_db(&rack_with_volume(Some(0.5)));
        assert!((halved - (-6.020_6)).abs() < 1e-4, "{halved}");

        // No ceiling clamp: the documented model maximum 4.0 converts
        // plainly to ~12.0412 dB, above the mixer's 12 dB fader max.
        let maxed = rack_master_volume_db(&rack_with_volume(Some(4.0)));
        assert!((maxed - 12.041_2).abs() < 1e-4, "{maxed}");
        assert!(maxed > crate::mixer::MAX_GAIN_DB, "{maxed}");
    }

    #[test]
    fn rack_master_volume_db_floors_non_positive_and_tiny_values() {
        // The floor is the mixer const it documents: -60 dB.
        assert_eq!(crate::mixer::MIN_GAIN_DB, -60.0);
        for volume in [0.0, -0.0, -1.0, -0.5] {
            assert_eq!(
                rack_master_volume_db(&rack_with_volume(Some(volume))),
                crate::mixer::MIN_GAIN_DB,
                "volume {volume}"
            );
        }
        // 0.001 is exactly the floor (-60 dB); smaller positives that
        // would convert below it are floored to it, not passed through.
        let at_floor = rack_master_volume_db(&rack_with_volume(Some(0.001)));
        assert!((at_floor - crate::mixer::MIN_GAIN_DB).abs() < 1e-4, "{at_floor}");
        assert_eq!(
            rack_master_volume_db(&rack_with_volume(Some(0.000_1))),
            crate::mixer::MIN_GAIN_DB
        );
    }

    #[test]
    fn rack_master_volume_db_non_finite_is_unity_and_helpers_are_pure() {
        for volume in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                rack_master_volume_db(&rack_with_volume(Some(volume))),
                0.0,
                "volume {volume}"
            );
        }
        // The linear form carries even a non-finite stored value
        // through untouched (faithful carry; see its doc comment).
        assert!(rack_master_volume_linear(&rack_with_volume(Some(f64::NAN))).is_nan());
        assert_eq!(
            rack_master_volume_linear(&rack_with_volume(Some(f64::INFINITY))),
            f64::INFINITY
        );

        // Pure: neither helper mutates the rack.
        let rack = rack_with_volume(Some(0.5));
        let before = rack.clone();
        let _ = rack_master_volume_linear(&rack);
        let _ = rack_master_volume_db(&rack);
        assert_eq!(rack, before);
    }

    // --- lookup by kind ------------------------------------------------------

    #[test]
    fn rack_effect_by_kind_and_index_find_first_trimmed_match() {
        // model_rack fixture (T1948): fx-eq ("eq", enabled) at 0,
        // fx-comp ("compressor", bypassed) at 1.
        let view = AudioRackView::from_model(&model_rack());
        assert_eq!(rack_effect_index_by_kind(&view, "eq"), Some(0));
        assert_eq!(rack_effect_by_kind(&view, "eq"), Some(&view.effects[0]));
        assert_eq!(rack_effect_index_by_kind(&view, "compressor"), Some(1));
        assert_eq!(
            rack_effect_by_kind(&view, "compressor"),
            Some(&view.effects[1])
        );

        // The query is trimmed before comparison.
        assert_eq!(rack_effect_index_by_kind(&view, "  eq\t"), Some(0));
        assert_eq!(
            rack_effect_by_kind(&view, "\ncompressor "),
            Some(&view.effects[1])
        );

        // The returned reference is the actual slot (here the
        // bypassed compressor), and the two helpers agree.
        let found = rack_effect_by_kind(&view, "compressor").expect("compressor present");
        assert!(std::ptr::eq(found, &view.effects[1]));
        assert_eq!(found.id, "fx-comp");
        assert!(found.is_bypassed(), "enabled state is irrelevant to lookup");
        assert_eq!(
            rack_effect_index_by_kind(&view, "compressor"),
            Some(view.effects.iter().position(|e| std::ptr::eq(e, found)).unwrap())
        );

        // Duplicates resolve to the first slot in rack order; an
        // unknown kind stored verbatim in the raw `kind: String` is
        // findable by its exact string.
        let dup = AudioRackView {
            effects: vec![
                AudioRackEffectView::new("fx-eq-1", "eq", true, BTreeMap::new()),
                AudioRackEffectView::new("fx-vol", "gain", true, BTreeMap::new()),
                AudioRackEffectView::new("fx-eq-2", "eq", false, BTreeMap::new()),
                AudioRackEffectView::new("fx-future", "futureFx", true, BTreeMap::new()),
            ],
            volume: Some(1.25),
            pan: Some(-0.5),
            extra: BTreeMap::new(),
        };
        assert_eq!(rack_effect_index_by_kind(&dup, "eq"), Some(0), "first match wins");
        let first_eq = rack_effect_by_kind(&dup, "eq").expect("eq present");
        assert!(std::ptr::eq(first_eq, &dup.effects[0]), "not the second eq");
        assert_eq!(first_eq.id, "fx-eq-1");
        assert_eq!(rack_effect_index_by_kind(&dup, "gain"), Some(1));
        assert_eq!(rack_effect_index_by_kind(&dup, "futureFx"), Some(3));
        assert_eq!(
            rack_effect_by_kind(&dup, "futureFx"),
            Some(&dup.effects[3])
        );
    }

    #[test]
    fn rack_effect_by_kind_and_index_blank_and_missing_are_none() {
        // Blank-kind slots are present to prove a blank query matches
        // nothing — not even them.
        let rack = AudioRackView {
            effects: vec![
                AudioRackEffectView::new("fx-blank", "", true, BTreeMap::new()),
                AudioRackEffectView::new("fx-spaces", "   ", true, BTreeMap::new()),
                AudioRackEffectView::new("fx-eq", "eq", true, BTreeMap::new()),
            ],
            volume: None,
            pan: None,
            extra: BTreeMap::new(),
        };
        for blank in ["", "   ", "\t\n"] {
            assert_eq!(
                rack_effect_by_kind(&rack, blank),
                None,
                "query {blank:?}"
            );
            assert_eq!(
                rack_effect_index_by_kind(&rack, blank),
                None,
                "query {blank:?}"
            );
        }
        // ...while a non-blank query still finds the real effect past
        // the blank-kind entries.
        assert_eq!(rack_effect_index_by_kind(&rack, "eq"), Some(2));
        assert_eq!(rack_effect_by_kind(&rack, " eq "), Some(&rack.effects[2]));

        // Missing kinds, case mismatches (comparison is exact after
        // trimming the query; stored values are verbatim), and empty
        // racks are all `None`.
        let view = AudioRackView::from_model(&model_rack());
        assert_eq!(rack_effect_by_kind(&view, "reverb"), None);
        assert_eq!(rack_effect_index_by_kind(&view, "reverb"), None);
        assert_eq!(rack_effect_by_kind(&view, "EQ"), None, "case-sensitive");
        assert_eq!(rack_effect_index_by_kind(&view, "EQ"), None, "case-sensitive");
        assert_eq!(rack_effect_by_kind(&view, "Eq"), None, "case-sensitive");
        assert_eq!(rack_effect_index_by_kind(&AudioRackView::default(), "eq"), None);
        assert_eq!(rack_effect_by_kind(&AudioRackView::default(), "eq"), None);
    }

    // --- rack param sanitization -------------------------------------------

    fn rack_with_dirty_params() -> AudioRackView {
        AudioRackView {
            effects: vec![
                AudioRackEffectView::new(
                    "fx-comp",
                    "compressor",
                    false,
                    BTreeMap::from([
                        // Finite numbers: kept exactly as stored.
                        ("threshold".to_string(), serde_json::json!(-24.5)),
                        ("ratio".to_string(), serde_json::json!(4)),
                        ("knee".to_string(), serde_json::json!(0)),
                        // Non-numbers (numeric-looking string included)
                        // and null: dropped.
                        ("label".to_string(), serde_json::json!("loud")),
                        ("ratioText".to_string(), serde_json::json!("4")),
                        ("makeupGain".to_string(), Value::Null),
                        ("flag".to_string(), serde_json::json!(true)),
                        // serde_json cannot store non-finite f64s
                        // (`json!(NaN)`/`json!(inf)` become `Null`), so
                        // these arrive as nulls and are dropped too;
                        // the retain predicate's finiteness check is
                        // the guard for any non-finite representation.
                        ("nanGain".to_string(), serde_json::json!(f64::NAN)),
                        ("infGain".to_string(), serde_json::json!(f64::INFINITY)),
                    ]),
                ),
                AudioRackEffectView::new(
                    "fx-gain",
                    "gain",
                    true,
                    BTreeMap::from([
                        ("gainDb".to_string(), serde_json::json!("6")),
                        ("other".to_string(), Value::Null),
                    ]),
                ),
            ],
            volume: Some(1.25),
            pan: Some(-0.5),
            extra: BTreeMap::new(),
        }
    }

    fn kept_compressor_params() -> BTreeMap<String, Value> {
        BTreeMap::from([
            ("knee".to_string(), serde_json::json!(0)),
            ("ratio".to_string(), serde_json::json!(4)),
            ("threshold".to_string(), serde_json::json!(-24.5)),
        ])
    }

    #[test]
    fn sanitize_rack_params_drops_string_null_and_non_finite_keeps_numbers() {
        let mut rack = rack_with_dirty_params();
        sanitize_rack_params(&mut rack);

        assert_eq!(rack.effects.len(), 2);
        // Numbers kept verbatim (int stays int); string/null/bool and
        // NaN/infinity entries dropped.
        assert_eq!(rack.effects[0].params, kept_compressor_params());
        // A slot whose params were all non-numeric ends up empty.
        assert!(rack.effects[1].params.is_empty());
        // Everything but params is untouched, enabled included.
        assert_eq!(rack.effects[0].id, "fx-comp");
        assert_eq!(rack.effects[0].kind, "compressor");
        assert!(!rack.effects[0].enabled, "enabled untouched");
        assert_eq!(rack.effects[1].id, "fx-gain");
        assert!(rack.effects[1].enabled, "enabled untouched");
        assert_eq!(rack.volume, Some(1.25));
        assert_eq!(rack.pan, Some(-0.5));
    }

    #[test]
    fn sanitized_rack_clones_and_leaves_input_untouched() {
        let rack = rack_with_dirty_params();
        let before = rack.clone();

        let cleaned = sanitized_rack(&rack);

        assert_eq!(rack, before, "clone form must not mutate its input");
        assert_ne!(cleaned, rack, "dirty entries were dropped in the copy");
        assert_eq!(cleaned.effects[0].params, kept_compressor_params());
        assert!(cleaned.effects[1].params.is_empty());
        assert!(!cleaned.effects[0].enabled);
        assert!(cleaned.effects[1].enabled);
        assert_eq!(cleaned.volume, Some(1.25));
        assert_eq!(cleaned.pan, Some(-0.5));

        // Empty rack sanitizes to itself.
        assert_eq!(
            sanitized_rack(&AudioRackView::default()),
            AudioRackView::default()
        );
    }

    // --- defaults-on-add (web spec defaults per kind) -----------------------

    /// Independently transcribed web defaults (T2887 audit parity
    /// table / core definition tables) the add paths must seed.
    fn expected_web_default_params(
        kind: AudioRackEffectKind,
    ) -> BTreeMap<String, Value> {
        use serde_json::json;
        match kind {
            AudioRackEffectKind::Gain => {
                BTreeMap::from([("gainDb".to_string(), json!(0))])
            }
            AudioRackEffectKind::Eq => BTreeMap::from([
                ("lowGain".to_string(), json!(0)),
                ("midGain".to_string(), json!(0)),
                ("midFreq".to_string(), json!(1000)),
                ("midQ".to_string(), json!(1)),
                ("highGain".to_string(), json!(0)),
            ]),
            AudioRackEffectKind::Compressor => BTreeMap::from([
                ("threshold".to_string(), json!(-24)),
                ("ratio".to_string(), json!(4)),
                ("attack".to_string(), json!(0.003)),
                ("release".to_string(), json!(0.25)),
                ("knee".to_string(), json!(30)),
                ("makeupGain".to_string(), json!(0)),
                ("keyHpf".to_string(), json!(20)),
            ]),
            AudioRackEffectKind::Limiter => BTreeMap::from([
                ("ceiling".to_string(), json!(-1)),
                ("release".to_string(), json!(0.1)),
            ]),
            AudioRackEffectKind::Reverb => BTreeMap::from([
                ("roomSize".to_string(), json!(0.5)),
                ("damping".to_string(), json!(0.5)),
                ("wetLevel".to_string(), json!(0.3)),
                ("dryLevel".to_string(), json!(1)),
            ]),
            AudioRackEffectKind::Delay => BTreeMap::from([
                ("time".to_string(), json!(0.3)),
                ("feedback".to_string(), json!(0.3)),
                ("wetLevel".to_string(), json!(0.3)),
            ]),
            AudioRackEffectKind::NoiseReduction => BTreeMap::from([
                ("threshold".to_string(), json!(-40)),
                ("reduction".to_string(), json!(0.5)),
                ("attack".to_string(), json!(10)),
                ("release".to_string(), json!(100)),
                ("focus".to_string(), json!("balanced")),
            ]),
            AudioRackEffectKind::DeHum => BTreeMap::from([
                ("frequency".to_string(), json!(60)),
                ("harmonics".to_string(), json!(4)),
                ("q".to_string(), json!(30)),
                ("depth".to_string(), json!(1)),
            ]),
            AudioRackEffectKind::DeClick => BTreeMap::from([
                ("sensitivity".to_string(), json!(0.5)),
                ("maxWidth".to_string(), json!(24)),
            ]),
            AudioRackEffectKind::DeClip => BTreeMap::from([
                ("threshold".to_string(), json!(-0.5)),
                ("maxRun".to_string(), json!(64)),
            ]),
            AudioRackEffectKind::DeEss => BTreeMap::from([
                ("frequency".to_string(), json!(6500)),
                ("bandwidthQ".to_string(), json!(1.5)),
                ("threshold".to_string(), json!(-30)),
                ("ratio".to_string(), json!(6)),
                ("attack".to_string(), json!(0.001)),
                ("release".to_string(), json!(0.05)),
                ("listen".to_string(), json!(0)),
            ]),
            AudioRackEffectKind::DeReverb => BTreeMap::from([
                ("amount".to_string(), json!(0.6)),
                ("rt60".to_string(), json!(0.8)),
                ("floor".to_string(), json!(-18)),
            ]),
            AudioRackEffectKind::Gate => BTreeMap::from([
                ("threshold".to_string(), json!(-50)),
                ("range".to_string(), json!(-30)),
                ("attack".to_string(), json!(0.002)),
                ("hold".to_string(), json!(0.05)),
                ("release".to_string(), json!(0.15)),
            ]),
            AudioRackEffectKind::BrickwallLimiter => BTreeMap::from([
                ("ceiling".to_string(), json!(-1)),
                ("release".to_string(), json!(0.1)),
            ]),
            AudioRackEffectKind::LowPass => BTreeMap::from([
                ("frequency".to_string(), json!(12000)),
                ("slope".to_string(), json!(12)),
            ]),
            AudioRackEffectKind::Chorus => BTreeMap::from([
                ("rate".to_string(), json!(0.8)),
                ("depth".to_string(), json!(0.5)),
                ("delay".to_string(), json!(12)),
                ("feedback".to_string(), json!(0)),
                ("spread".to_string(), json!(0.5)),
                ("mix".to_string(), json!(0.5)),
            ]),
            AudioRackEffectKind::Flanger => BTreeMap::from([
                ("rate".to_string(), json!(0.25)),
                ("depth".to_string(), json!(0.7)),
                ("delay".to_string(), json!(2)),
                ("feedback".to_string(), json!(0.5)),
                ("spread".to_string(), json!(0.25)),
                ("mix".to_string(), json!(0.5)),
            ]),
            AudioRackEffectKind::Phaser => BTreeMap::from([
                ("rate".to_string(), json!(0.5)),
                ("depth".to_string(), json!(0.8)),
                ("frequency".to_string(), json!(800)),
                ("feedback".to_string(), json!(0.4)),
                ("stages".to_string(), json!(4)),
                ("mix".to_string(), json!(0.5)),
            ]),
            AudioRackEffectKind::Distortion => BTreeMap::from([
                ("mode".to_string(), json!(0)),
                ("drive".to_string(), json!(12)),
                ("tone".to_string(), json!(12000)),
                ("level".to_string(), json!(-6)),
                ("mix".to_string(), json!(1)),
            ]),
            AudioRackEffectKind::StereoWidth => BTreeMap::from([
                ("width".to_string(), json!(1)),
                ("midGain".to_string(), json!(0)),
            ]),
            AudioRackEffectKind::InvertPolarity => BTreeMap::from([
                ("left".to_string(), json!(1)),
                ("right".to_string(), json!(1)),
            ]),
            AudioRackEffectKind::ChannelMap => {
                BTreeMap::from([("mode".to_string(), json!(0))])
            }
        }
    }

    #[test]
    fn add_effect_seeds_web_defaults_for_every_kind() {
        for kind in AudioRackEffectKind::ALL.iter().copied() {
            let expected = expected_web_default_params(kind);
            assert!(!expected.is_empty(), "{kind:?}: every kind seeds defaults");
            assert_eq!(
                default_rack_effect_params(kind),
                expected,
                "{kind:?} defaults table"
            );
            // The minting helper the panel add paths delegate to.
            let made = make_effect_view(kind, &[]);
            assert_eq!(made.kind, kind.as_str(), "{kind:?}");
            assert!(made.enabled, "{kind:?}");
            assert_eq!(made.params, expected, "{kind:?} make_effect_view");
            // Rack-level add path.
            let mut rack = AudioRackView::default();
            let added = rack.add_effect(kind).expect("empty rack accepts");
            assert_eq!(added.params, expected, "{kind:?} rack add_effect");
            assert_eq!(rack.effects[0].params, expected, "{kind:?} stored");
            // Panel-level wire-string add path.
            let mut state = AudioRackPanelState::default();
            let panel_added = state
                .add_effect_by_wire_str(kind.as_str())
                .expect("known wire kind");
            assert_eq!(panel_added.params, expected, "{kind:?} panel add");
        }

        // The two named string-param rules, spelled out:
        let compressor = default_rack_effect_params(AudioRackEffectKind::Compressor);
        assert!(
            !compressor.contains_key("keySource"),
            "keySource has no web default and stays absent (= unkeyed)"
        );
        let noise = default_rack_effect_params(AudioRackEffectKind::NoiseReduction);
        assert_eq!(
            noise.get("focus"),
            Some(&serde_json::json!("balanced")),
            "web seeds focus=balanced"
        );
    }

    #[test]
    fn seeded_defaults_survive_sanitize_and_model_round_trip() {
        for kind in AudioRackEffectKind::ALL.iter().copied() {
            let expected = expected_web_default_params(kind);
            let mut rack = AudioRackView::default();
            let added = rack.add_effect(kind).expect("empty rack accepts");
            assert_eq!(added.params, expected, "{kind:?} seeded");

            // Model round trip: to_model -> from_model -> apply_to_model.
            let model = rack.to_model();
            assert_eq!(model.effects[0].params, expected, "{kind:?} to_model");
            let round_tripped = AudioRackView::from_model(&model);
            assert_eq!(
                round_tripped.effects[0].params, expected,
                "{kind:?} from_model"
            );
            assert_eq!(
                round_tripped.apply_to_model(&model),
                model,
                "{kind:?} apply_to_model round trip"
            );

            // Sanitize round trip: seeded defaults are untouched, in
            // place and in clone form (focus="balanced" included).
            let mut sanitized = round_tripped.clone();
            sanitize_rack_params(&mut sanitized);
            assert_eq!(
                sanitized.effects[0].params, expected,
                "{kind:?} sanitize_rack_params"
            );
            assert_eq!(
                sanitized_rack(&round_tripped).effects[0].params, expected,
                "{kind:?} sanitized_rack"
            );
            assert_eq!(
                round_tripped.effects[0].params, expected,
                "{kind:?} sanitize clone leaves input untouched"
            );
        }
    }

    #[test]
    fn sanitize_keeps_valid_noise_focus_and_drops_other_strings() {
        let mut rack = AudioRackView {
            effects: vec![
                AudioRackEffectView::new(
                    "fx-noise-ok",
                    "noiseReduction",
                    true,
                    BTreeMap::from([
                        ("focus".to_string(), serde_json::json!("speech")),
                        ("threshold".to_string(), serde_json::json!(-40)),
                        ("label".to_string(), serde_json::json!("loud")),
                    ]),
                ),
                AudioRackEffectView::new(
                    "fx-noise-bad",
                    "noiseReduction",
                    true,
                    BTreeMap::from([
                        ("focus".to_string(), serde_json::json!("bogus")),
                        ("threshold".to_string(), serde_json::json!(-40)),
                    ]),
                ),
                AudioRackEffectView::new(
                    "fx-comp-keyed",
                    "compressor",
                    true,
                    BTreeMap::from([
                        (
                            "keySource".to_string(),
                            serde_json::json!("track:drums"),
                        ),
                        ("ratio".to_string(), serde_json::json!(4)),
                    ]),
                ),
            ],
            volume: None,
            pan: None,
            extra: BTreeMap::new(),
        };
        sanitize_rack_params(&mut rack);
        assert_eq!(
            rack.effects[0].params.get("focus"),
            Some(&serde_json::json!("speech")),
            "valid focus strings survive"
        );
        assert!(!rack.effects[0].params.contains_key("label"));
        assert!(
            !rack.effects[1].params.contains_key("focus"),
            "unknown focus values are dropped"
        );
        assert!(
            !rack.effects[2].params.contains_key("keySource"),
            "keySource strings remain dropped by this numeric sanitizer"
        );
        assert_eq!(
            rack.effects[2].params.get("ratio"),
            Some(&serde_json::json!(4))
        );
    }

    // --- panel state: add-effect menu --------------------------------------

    #[test]
    fn panel_state_menu_open_close_toggle() {
        let mut state = AudioRackPanelState::default();
        assert!(!state.is_add_menu_open());
        assert!(!state.add_menu_open);

        state.open_add_menu();
        assert!(state.is_add_menu_open());
        state.open_add_menu();
        assert!(state.is_add_menu_open(), "open is idempotent");
        state.toggle_add_menu();
        assert!(!state.is_add_menu_open());
        state.toggle_add_menu();
        assert!(state.is_add_menu_open());
        state.close_add_menu();
        assert!(!state.is_add_menu_open());
    }

    #[test]
    fn panel_state_add_effect_appends_enabled_and_closes_menu() {
        let mut state = AudioRackPanelState::default();
        state.open_add_menu();

        let added = state
            .add_effect(AudioRackEffectKind::Eq)
            .expect("empty rack accepts");
        assert_eq!(added.id, "rackfx-eq-1");
        assert_eq!(added.kind, "eq");
        assert_eq!(added.name(), "Parametric EQ");
        assert!(added.enabled && !added.is_bypassed());
        assert_eq!(
            added.params,
            default_rack_effect_params(AudioRackEffectKind::Eq),
            "add seeds the web defaults for the kind"
        );
        assert!(!state.is_add_menu_open(), "selection closes the menu");
        assert_eq!(state.rack.len(), 1);
        assert_eq!(state.rack.effects[0], added);

        // Wire-string form: known kind adds, second gets a unique id.
        state.open_add_menu();
        let second = state
            .add_effect_by_wire_str("noiseReduction")
            .expect("known wire kind");
        assert_eq!(second.kind, "noiseReduction");
        assert_eq!(second.name(), "Noise Reduction");
        assert_eq!(second.id, "rackfx-noiseReduction-1");
        assert!(!state.is_add_menu_open());

        // Unknown wire kinds are rejected without mutating anything.
        state.open_add_menu();
        assert_eq!(state.add_effect_by_wire_str("futureFx"), None);
        assert_eq!(state.rack.len(), 2);
        assert!(state.is_add_menu_open(), "failed add leaves menu untouched");

        // Ids stay unique among current slots after a removal.
        let removed = state.remove_effect(0).expect("slot 0 exists");
        assert_eq!(removed.id, "rackfx-eq-1");
        let third = state.add_effect(AudioRackEffectKind::Eq).expect("room again");
        assert_eq!(third.id, "rackfx-eq-1", "smallest free number reused");
        let ids: std::collections::BTreeSet<&str> =
            state.rack.effects.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids.len(), state.rack.len(), "ids unique");
    }

    #[test]
    fn panel_state_add_respects_max_effects_cap() {
        assert_eq!(MAX_RACK_EFFECTS, 12, "core default cap");
        let mut state = AudioRackPanelState::default();
        for _ in 0..MAX_RACK_EFFECTS {
            assert!(state.add_effect(AudioRackEffectKind::Gain).is_some());
        }
        assert_eq!(state.rack.len(), MAX_RACK_EFFECTS);
        assert!(state.rack.is_full());

        state.open_add_menu();
        assert_eq!(state.add_effect(AudioRackEffectKind::Gain), None);
        assert_eq!(state.rack.len(), MAX_RACK_EFFECTS, "full rack unchanged");
        assert!(state.is_add_menu_open(), "failed add leaves menu untouched");
    }

    #[test]
    fn panel_state_from_model_toggle_and_apply() {
        let model = model_rack();
        let mut state = AudioRackPanelState::from_model(&model);
        assert_eq!(state.rack.len(), 2);
        assert!(!state.is_add_menu_open(), "menu starts closed");
        // Unedited: exact round trip, rack extra preserved.
        assert_eq!(state.apply_to_model(&model), model);

        // Toggling slot 1 (bypassed compressor) on flips only bypassed.
        assert!(state.toggle_effect_enabled(1));
        assert!(!state.toggle_effect_enabled(99));
        let applied = state.apply_to_model(&model);
        assert_eq!(applied.effects[1].effect_type, "compressor");
        assert!(!applied.effects[1].bypassed);
        assert_eq!(applied.effects[0], model.effects[0]);
        assert_eq!(applied.extra, model.extra);
        assert_eq!(applied.volume, model.volume);
        assert_eq!(applied.pan, model.pan);

        // to_model delegates to the rack view's conversion, which
        // now carries the view's captured rack extra (T3074).
        let fresh = state.to_model();
        assert_eq!(fresh.extra, model.extra);
        assert!(!fresh.effects[1].bypassed);
    }

    // --- export filter chain (audio_fx_filter_chain) ----------------------

    use serde_json::json;

    fn chain_effect(kind: &str, enabled: bool, params: &[(&str, Value)]) -> AudioRackEffectView {
        AudioRackEffectView::new(
            "fx-chain",
            kind,
            enabled,
            params
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect(),
        )
    }

    fn chain_rack(effects: Vec<AudioRackEffectView>) -> AudioRackView {
        AudioRackView {
            effects,
            volume: None,
            pan: None,
            extra: BTreeMap::new(),
        }
    }

    fn single_chain(kind: &str, params: &[(&str, Value)]) -> Option<String> {
        audio_fx_filter_chain(&chain_rack(vec![chain_effect(kind, true, params)]))
    }

    #[test]
    fn filter_chain_empty_disabled_unmappable_and_neutral_are_none() {
        // Empty rack / empty panel state.
        assert_eq!(audio_fx_filter_chain(&AudioRackView::default()), None);
        assert_eq!(
            audio_fx_filter_chain_for_panel_state(&AudioRackPanelState::default()),
            None
        );

        // Disabled (bypassed) slots never contribute, even mappable ones.
        let disabled = chain_rack(vec![chain_effect("gain", false, &[("gainDb", json!(6))])]);
        assert_eq!(audio_fx_filter_chain(&disabled), None);

        // Enabled but unmappable kinds contribute nothing (no faked
        // equivalents): every documented unmappable kind.
        for kind in [
            "reverb",
            "delay",
            "noiseReduction",
            "deHum",
            "deClick",
            "deClip",
            "deEss",
            "deReverb",
            "brickwallLimiter",
            "chorus",
            "flanger",
            "phaser",
            "distortion",
            "stereoWidth",
            "invertPolarity",
            "channelMap",
        ] {
            assert_eq!(single_chain(kind, &[]), None, "{kind} must be skipped");
        }

        // Unknown kinds are preserved in state but never mapped.
        assert_eq!(single_chain("futureFx", &[]), None);

        // Neutral mappable stages are omitted: gain at (or defaulting
        // to) 0 dB, and an eq with every band at 0 dB.
        assert_eq!(single_chain("gain", &[("gainDb", json!(0))]), None);
        assert_eq!(single_chain("gain", &[]), None);
        assert_eq!(
            single_chain(
                "eq",
                &[
                    ("lowGain", json!(0)),
                    ("midGain", json!(0)),
                    ("highGain", json!(0)),
                ]
            ),
            None
        );

        // A sidechain-keyed compressor cannot be represented by a
        // plain chain segment, so it is skipped, not unkeyed.
        assert_eq!(
            single_chain(
                "compressor",
                &[("threshold", json!(-20)), ("keySource", json!("track:abc"))]
            ),
            None
        );
    }

    #[test]
    fn filter_chain_single_kind_exact_strings() {
        // gain: +6 dB -> 10^(6/20) = 1.995262..., 4dp trimmed.
        assert_eq!(
            single_chain("gain", &[("gainDb", json!(6))]).as_deref(),
            Some("volume=1.9953")
        );

        // eq: all three bands, in low/mid/high order.
        assert_eq!(
            single_chain(
                "eq",
                &[
                    ("lowGain", json!(3)),
                    ("midGain", json!(-2)),
                    ("midFreq", json!(800)),
                    ("midQ", json!(2)),
                    ("highGain", json!(4)),
                ]
            )
            .as_deref(),
            Some(
                "lowshelf=frequency=120:gain=3,\
                 equalizer=frequency=800:width_type=q:width=2:gain=-2,\
                 highshelf=frequency=6000:gain=4"
            )
        );

        // compressor: seconds become milliseconds.
        assert_eq!(
            single_chain(
                "compressor",
                &[
                    ("threshold", json!(-20)),
                    ("ratio", json!(3)),
                    ("attack", json!(0.01)),
                    ("release", json!(0.2)),
                    ("knee", json!(10)),
                    ("makeupGain", json!(2)),
                ]
            )
            .as_deref(),
            Some("acompressor=threshold=-20:ratio=3:attack=10:release=200:knee=10:makeup=2")
        );

        // compressor with empty params uses the core defaults
        // (knee 30 clamps to ffmpeg's 20).
        assert_eq!(
            single_chain("compressor", &[]).as_deref(),
            Some("acompressor=threshold=-24:ratio=4:attack=3:release=250:knee=20:makeup=0")
        );

        // limiter: -2 dB ceiling -> 10^(-2/20) = 0.794328...
        assert_eq!(
            single_chain(
                "limiter",
                &[("ceiling", json!(-2)), ("release", json!(0.15))]
            )
            .as_deref(),
            Some("alimiter=limit=0.7943:release=150")
        );

        // gate: `range` is not emitted (no agate equivalent).
        assert_eq!(
            single_chain(
                "gate",
                &[
                    ("threshold", json!(-48)),
                    ("range", json!(-24)),
                    ("attack", json!(0.002)),
                    ("hold", json!(0.08)),
                    ("release", json!(0.2)),
                ]
            )
            .as_deref(),
            Some("agate=threshold=-48:attack=2:hold=80:release=200")
        );

        // lowPass: 24 dB/oct is two cascaded 12 dB/oct stages.
        assert_eq!(
            single_chain(
                "lowPass",
                &[("frequency", json!(3400)), ("slope", json!(24))]
            )
            .as_deref(),
            Some("lowpass=frequency=3400,lowpass=frequency=3400")
        );

        // lowPass defaults: one stage at the core default cutoff.
        assert_eq!(
            single_chain("lowPass", &[]).as_deref(),
            Some("lowpass=frequency=12000")
        );
    }

    #[test]
    fn filter_chain_joins_enabled_mappable_in_rack_order() {
        let rack = chain_rack(vec![
            chain_effect("gain", true, &[("gainDb", json!(-6))]),
            // Unmappable: skipped without disturbing the order.
            chain_effect("reverb", true, &[]),
            chain_effect("eq", true, &[("midGain", json!(5))]),
            // Disabled: skipped.
            chain_effect("compressor", false, &[]),
            chain_effect(
                "limiter",
                true,
                &[("ceiling", json!(-1)), ("release", json!(0.1))],
            ),
        ]);
        let before = rack.clone();

        let expected = "volume=0.5012,\
            equalizer=frequency=1000:width_type=q:width=1:gain=5,\
            alimiter=limit=0.8913:release=100";
        assert_eq!(audio_fx_filter_chain(&rack).as_deref(), Some(expected));
        // The panel-state wrapper builds from the same rack.
        assert_eq!(
            audio_fx_filter_chain_for_panel_state(&AudioRackPanelState::new(rack.clone()))
                .as_deref(),
            Some(expected)
        );
        // Pure builder: the rack (params included) is untouched.
        assert_eq!(rack, before);
    }

    #[test]
    fn filter_chain_sanitizes_out_of_range_and_non_numeric_params() {
        // gainDb clamps to the +24 dB core max: 10^(24/20) = 15.8489...
        assert_eq!(
            single_chain("gain", &[("gainDb", json!(999))]).as_deref(),
            Some("volume=15.8489")
        );

        // Compressor params clamp into their core ranges (knee then
        // into ffmpeg's 0..20 range).
        assert_eq!(
            single_chain(
                "compressor",
                &[
                    ("threshold", json!(-999)),
                    ("ratio", json!(0)),
                    ("attack", json!(999)),
                    ("release", json!(-5)),
                    ("knee", json!(999)),
                    ("makeupGain", json!(999)),
                ]
            )
            .as_deref(),
            Some("acompressor=threshold=-60:ratio=1:attack=1000:release=10:knee=20:makeup=24")
        );

        // EQ gains/frequency/Q clamp into their core ranges.
        assert_eq!(
            single_chain(
                "eq",
                &[
                    ("lowGain", json!(999)),
                    ("midGain", json!(-999)),
                    ("midFreq", json!(1)),
                    ("midQ", json!(999)),
                    ("highGain", json!(999)),
                ]
            )
            .as_deref(),
            Some(
                "lowshelf=frequency=120:gain=24,\
                 equalizer=frequency=200:width_type=q:width=10:gain=-24,\
                 highshelf=frequency=6000:gain=24"
            )
        );

        // lowPass frequency clamps to 100 Hz and slope to 4 stages.
        assert_eq!(
            single_chain(
                "lowPass",
                &[("frequency", json!(1)), ("slope", json!(999))]
            )
            .as_deref(),
            Some(
                "lowpass=frequency=100,lowpass=frequency=100,\
                 lowpass=frequency=100,lowpass=frequency=100"
            )
        );

        // Non-numeric params fall back to core defaults: a string
        // gainDb behaves as 0 dB (neutral, omitted), and a string
        // compressor threshold behaves as the -24 dB default.
        assert_eq!(single_chain("gain", &[("gainDb", json!("6"))]), None);
        assert_eq!(
            single_chain("compressor", &[("threshold", json!("loud"))]).as_deref(),
            Some("acompressor=threshold=-24:ratio=4:attack=3:release=250:knee=20:makeup=0")
        );
    }

    // --- rack preset persistence -------------------------------------------

    fn rack_preset_temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "openreel-audio-rack-presets-test-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn two_effect_preset_rack() -> AudioRackView {
        AudioRackView {
            effects: vec![
                AudioRackEffectView::new(
                    "fx-eq",
                    "eq",
                    true,
                    BTreeMap::from([
                        ("lowGain".to_string(), json!(3)),
                        ("midGain".to_string(), json!(-2)),
                    ]),
                ),
                AudioRackEffectView::new(
                    "fx-comp",
                    "compressor",
                    false,
                    BTreeMap::from([("threshold".to_string(), json!(-20))]),
                ),
            ],
            volume: Some(1.25),
            pan: Some(-0.5),
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn rack_preset_roundtrip_two_effect_rack_in_temp_dir() {
        let dir = rack_preset_temp_dir("roundtrip");
        // Nested path: parent dirs do not exist yet; save must create them.
        let path = dir.join("nested").join("audio-rack-presets.json");
        let rack = two_effect_preset_rack();

        // Missing file / missing name are first-run Ok(None) / empty list.
        assert_eq!(load_rack_preset(&path, "My Rack"), Ok(None));
        assert_eq!(list_rack_presets(&path), Ok(Vec::<String>::new()));

        save_rack_preset(&path, "My Rack", &rack).expect("save rack preset");
        let text = std::fs::read_to_string(&path).expect("preset file written");
        assert!(text.contains('\n'), "pretty JSON expected:\n{text}");
        assert!(text.contains("\"My Rack\""), "{text}");
        assert!(text.contains("\"effects\""), "{text}");
        assert!(text.contains("\"compressor\""), "{text}");
        // No temp sibling is left behind after the atomic rename.
        assert!(!path.with_extension("json.tmp").exists());

        let loaded = load_rack_preset(&path, "My Rack")
            .expect("load rack preset")
            .expect("preset present after save");
        assert_eq!(
            loaded,
            AudioRackPreset {
                name: "My Rack".to_string(),
                rack: rack.clone(),
            }
        );
        assert_eq!(loaded.rack.effects.len(), 2);
        assert_eq!(loaded.rack.volume, Some(1.25));
        assert_eq!(loaded.rack.pan, Some(-0.5));
        // Lookup trims surrounding whitespace like save does.
        assert_eq!(
            load_rack_preset(&path, "  My Rack  "),
            Ok(Some(loaded.clone()))
        );
        assert_eq!(load_rack_preset(&path, "Absent"), Ok(None));
        assert_eq!(list_rack_presets(&path), Ok(vec!["My Rack".to_string()]));

        // A second preset preserves the first; listing is sorted.
        save_rack_preset(&path, "A Empty", &AudioRackView::default())
            .expect("save second preset");
        assert_eq!(
            list_rack_presets(&path),
            Ok(vec!["A Empty".to_string(), "My Rack".to_string()])
        );
        assert_eq!(load_rack_preset(&path, "My Rack"), Ok(Some(loaded)));

        // Overwriting under the same trimmed name replaces, no duplicate.
        let mut replacement = rack;
        replacement.volume = Some(0.5);
        save_rack_preset(&path, " My Rack ", &replacement).expect("overwrite preset");
        assert_eq!(
            list_rack_presets(&path),
            Ok(vec!["A Empty".to_string(), "My Rack".to_string()])
        );
        let overwritten = load_rack_preset(&path, "My Rack")
            .expect("load overwritten preset")
            .expect("preset still present");
        assert_eq!(overwritten.name, "My Rack");
        assert_eq!(overwritten.rack, replacement);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rack_preset_blank_names_err_and_write_nothing() {
        let dir = rack_preset_temp_dir("blank-name");
        let path = dir.join("audio-rack-presets.json");
        for blank in ["", "   "] {
            let err = save_rack_preset(&path, blank, &AudioRackView::default())
                .expect_err("blank save must fail");
            assert!(err.contains("blank"), "{err}");
            assert!(
                load_rack_preset(&path, blank).is_err(),
                "blank load must fail: {blank:?}"
            );
        }
        assert!(!path.exists(), "rejected saves create no file");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rack_preset_malformed_file_errs_without_clobbering() {
        let dir = rack_preset_temp_dir("malformed");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("audio-rack-presets.json");
        let path_text = path.display().to_string();

        // ("[]" is no longer malformed: a bare list is a v1
        // presets shape since T3074, and "[]" is its empty form —
        // covered by the v1/v2/version tests below.)
        for contents in ["{ not json !!!", "42", "\"presets\""] {
            std::fs::write(&path, contents).expect("write malformed presets");
            let err = load_rack_preset(&path, "x").expect_err("malformed load must fail");
            assert!(err.contains(&path_text), "{contents:?} -> {err}");
            let err = list_rack_presets(&path).expect_err("malformed list must fail");
            assert!(err.contains(&path_text), "{contents:?} -> {err}");
            // Saving onto a malformed file errors instead of clobbering it.
            assert!(save_rack_preset(&path, "x", &AudioRackView::default()).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
        }

        // A well-formed map with a bad rack entry: listing its key
        // succeeds, loading that entry names the preset and the path.
        std::fs::write(&path, r#"{"Bad": {"effects": "nope"}}"#)
            .expect("write bad-entry presets");
        assert_eq!(list_rack_presets(&path), Ok(vec!["Bad".to_string()]));
        let err = load_rack_preset(&path, "Bad").expect_err("bad rack entry must fail");
        assert!(err.contains("\"Bad\""), "{err}");
        assert!(err.contains(&path_text), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rack_preset_delete_removes_only_named_entry_and_reports_missing() {
        let dir = rack_preset_temp_dir("delete");
        let path = dir.join("audio-rack-presets.json");
        let rack = two_effect_preset_rack();
        save_rack_preset(&path, "My Rack", &rack).expect("save first preset");
        save_rack_preset(&path, "A Empty", &AudioRackView::default())
            .expect("save second preset");

        // Deleting one entry leaves the other loadable and intact.
        assert_eq!(delete_rack_preset(&path, " My Rack "), Ok(true));
        assert_eq!(list_rack_presets(&path), Ok(vec!["A Empty".to_string()]));
        assert_eq!(load_rack_preset(&path, "My Rack"), Ok(None));
        assert_eq!(
            load_rack_preset(&path, "A Empty"),
            Ok(Some(AudioRackPreset {
                name: "A Empty".to_string(),
                rack: AudioRackView::default(),
            }))
        );
        assert!(!path.with_extension("json.tmp").exists(), "no temp sibling left");

        // A missing name is Ok(false) and rewrites nothing.
        let before = std::fs::read_to_string(&path).expect("presets file present");
        assert_eq!(delete_rack_preset(&path, "My Rack"), Ok(false));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        // A missing file is Ok(false) and creates nothing.
        let missing = dir.join("missing").join("audio-rack-presets.json");
        assert_eq!(delete_rack_preset(&missing, "My Rack"), Ok(false));
        assert!(!missing.exists(), "failed deletes create no file");

        // Blank names err (like save/load) and write nothing.
        for blank in ["", "   "] {
            let err = delete_rack_preset(&path, blank).expect_err("blank delete must fail");
            assert!(err.contains("blank"), "{err}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        // A malformed file errors naming the path and is not clobbered.
        let path_text = path.display().to_string();
        std::fs::write(&path, "{ not json !!!").expect("write malformed presets");
        let err = delete_rack_preset(&path, "A Empty").expect_err("malformed delete must fail");
        assert!(err.contains(&path_text), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json !!!");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rack_presets_path_uses_config_dir_and_file_name() {
        // Mirrors color::color_grade_presets_path / export_dialog::
        // presets_file_path: the default file lives directly in
        // the per-user config dir under its pinned file name.
        assert_eq!(RACK_PRESETS_FILE_NAME, "audio_rack_presets.json");
        let config_dir = crate::settings::config_dir();
        let path = rack_presets_path();
        assert!(path.ends_with(RACK_PRESETS_FILE_NAME));
        assert_eq!(path.parent(), Some(config_dir.as_path()));
        assert_eq!(path, config_dir.join(RACK_PRESETS_FILE_NAME));
    }

    // --- panel-state preset operations -------------------------------------

    #[test]
    fn panel_preset_defaults_are_empty() {
        for state in [
            AudioRackPanelState::default(),
            AudioRackPanelState::new(AudioRackView::default()),
            AudioRackPanelState::from_model(&model_rack()),
        ] {
            assert!(state.preset_names.is_empty(), "starts with no cached names");
            assert_eq!(state.preset_name_draft, "", "starts with a blank draft");
            assert_eq!(state.preset_status, None, "starts with no status");
            assert_eq!(
                state.preset_status_kind,
                RackPresetStatusKind::Info,
                "status kind defaults to Info"
            );
        }
    }

    #[test]
    fn panel_preset_save_apply_delete_roundtrip_in_temp_dir() {
        let dir = rack_preset_temp_dir("panel-roundtrip");
        let path = dir.join("audio-rack-presets.json");
        let rack = two_effect_preset_rack();
        let mut state = AudioRackPanelState::new(rack.clone());

        // Save under a padded name: stored trimmed, list refreshed,
        // status exactly "Saved preset {name}" (export_dialog core).
        assert!(state.save_current_preset_to(&path, "  My Rack  "));
        assert_eq!(state.preset_status.as_deref(), Some("Saved preset My Rack"));
        assert_eq!(state.preset_status_kind, RackPresetStatusKind::Info);
        assert_eq!(state.preset_names, vec!["My Rack".to_string()]);
        assert_eq!(
            load_rack_preset(&path, "My Rack"),
            Ok(Some(AudioRackPreset {
                name: "My Rack".to_string(),
                rack: rack.clone(),
            }))
        );

        // Apply replaces the whole chain and adopts the stored
        // name as the draft (so the list highlights it).
        state.rack = AudioRackView::default();
        state.preset_name_draft = "stale".to_string();
        assert!(state.apply_rack_preset_from(&path, "My Rack"));
        assert_eq!(state.rack, rack);
        assert_eq!(state.preset_name_draft, "My Rack");
        assert_eq!(state.preset_status.as_deref(), Some("Loaded preset My Rack"));
        assert_eq!(state.preset_status_kind, RackPresetStatusKind::Info);

        // Delete refreshes the list, clears a draft naming the
        // preset, and leaves the loaded chain in place.
        assert!(state.delete_preset_from(&path, "My Rack"));
        assert_eq!(state.preset_status.as_deref(), Some("Deleted preset My Rack"));
        assert_eq!(state.preset_status_kind, RackPresetStatusKind::Info);
        assert!(state.preset_names.is_empty());
        assert_eq!(state.preset_name_draft, "", "draft naming the preset is cleared");
        assert_eq!(state.rack, rack, "delete does not unload the edited chain");
        assert_eq!(load_rack_preset(&path, "My Rack"), Ok(None));

        // Deleting again reports not-found as an error status.
        assert!(!state.delete_preset_from(&path, "My Rack"));
        assert_eq!(
            state.preset_status.as_deref(),
            Some("Preset not found: My Rack")
        );
        assert_eq!(state.preset_status_kind, RackPresetStatusKind::Error);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn panel_preset_blank_save_and_missing_apply_report_errors_without_mutating_rack() {
        let dir = rack_preset_temp_dir("panel-errors");
        let path = dir.join("audio-rack-presets.json");
        let mut state = AudioRackPanelState::from_model(&model_rack());
        state.preset_names = vec!["Keep".to_string()];
        let rack_before = state.rack.clone();

        // Blank save: intercepted before any file access.
        for blank in ["", "   "] {
            assert!(!state.save_current_preset_to(&path, blank));
            assert_eq!(
                state.preset_status.as_deref(),
                Some("Preset name must not be empty")
            );
            assert_eq!(state.preset_status_kind, RackPresetStatusKind::Error);
        }
        assert!(!path.exists(), "blank saves create no file");
        assert_eq!(state.preset_names, vec!["Keep".to_string()], "list untouched");
        assert_eq!(state.rack, rack_before);

        // Missing apply (missing file): error status, chain untouched.
        assert!(!state.apply_rack_preset_from(&path, "Absent"));
        assert_eq!(
            state.preset_status.as_deref(),
            Some("Preset not found: Absent")
        );
        assert_eq!(state.preset_status_kind, RackPresetStatusKind::Error);
        assert_eq!(state.rack, rack_before, "failed apply leaves the chain");
        assert_eq!(state.preset_name_draft, "", "failed apply leaves the draft");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn panel_preset_refresh_from_missing_and_malformed_sets_status() {
        let dir = rack_preset_temp_dir("panel-refresh");
        let path = dir.join("audio-rack-presets.json");
        let mut state = AudioRackPanelState::default();
        state.preset_names = vec!["Stale".to_string()];
        state.set_preset_status_error("old error");

        // Missing file lists empty and clears the stale status.
        state.refresh_presets_from(&path);
        assert!(state.preset_names.is_empty());
        assert_eq!(state.preset_status, None, "successful refresh clears status");
        assert_eq!(state.preset_status_kind, RackPresetStatusKind::Info);

        // Malformed file clears the list and reports the error
        // (naming the path) in red.
        std::fs::create_dir_all(&dir).expect("create temp dir");
        std::fs::write(&path, "{ not json !!!").expect("write malformed presets");
        state.preset_names = vec!["Stale".to_string()];
        state.refresh_presets_from(&path);
        assert!(state.preset_names.is_empty(), "failed refresh clears the list");
        let status = state.preset_status.clone().expect("failed refresh sets status");
        assert!(status.contains(&path.display().to_string()), "{status}");
        assert_eq!(state.preset_status_kind, RackPresetStatusKind::Error);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn panel_render_with_preset_section_no_click_mutates_nothing() {
        // Headless render smoke (the inspector audio-section test
        // pattern): the Presets section shows the cached list
        // only — no filesystem access and no state change when
        // nothing is clicked.
        let mut state = AudioRackPanelState::from_model(&model_rack());
        state.preset_names = vec!["My Rack".to_string(), "Other".to_string()];
        state.preset_name_draft = "My Rack".to_string();
        state.set_preset_status_info("Loaded preset My Rack");
        let before = state.clone();

        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_audio_rack_panel(ui, &mut state);
            });
        });
        assert_eq!(state, before, "no-click render must not mutate state");
    }

    // --- param spec table + editors (T2921) --------------------------------

    #[test]
    fn rack_param_specs_cover_all_81_web_params_matching_seeded_defaults() {
        // The T2887 audit count: 81 numeric web param specs.
        assert_eq!(rack_param_spec_count(), 81);
        for kind in AudioRackEffectKind::ALL.iter().copied() {
            let specs = rack_effect_param_specs(kind);
            assert!(!specs.is_empty(), "{kind:?}");
            assert_eq!(
                rack_param_specs_for_wire(kind.as_str()),
                specs,
                "{kind:?} wire lookup"
            );
            // Keys unique; every spec well-formed (stepped, ranged,
            // default inside the range, labelled).
            let mut keys = std::collections::BTreeSet::new();
            for spec in specs {
                assert!(keys.insert(spec.key), "{kind:?} duplicate {}", spec.key);
                assert!(spec.min <= spec.max, "{kind:?}.{}", spec.key);
                assert!(spec.step > 0.0, "{kind:?}.{}", spec.key);
                assert!(
                    spec.default >= spec.min && spec.default <= spec.max,
                    "{kind:?}.{} default in range",
                    spec.key
                );
                assert!(!spec.label.is_empty(), "{kind:?}.{}", spec.key);
                assert!(
                    !spec.is_select() || spec.options.len() > 1,
                    "{kind:?}.{} select needs options",
                    spec.key
                );
            }
            // Spec defaults are exactly the seeded defaults (T2910
            // table), and every seeded param except the string
            // `focus` has a numeric spec.
            let seeded = default_rack_effect_params(kind);
            for spec in specs {
                assert_eq!(
                    seeded.get(spec.key).and_then(Value::as_f64),
                    Some(spec.default),
                    "{kind:?}.{} seeded default vs spec",
                    spec.key
                );
            }
            for key in seeded.keys() {
                if key == NOISE_REDUCTION_FOCUS_PARAM {
                    assert_eq!(kind, AudioRackEffectKind::NoiseReduction);
                } else {
                    assert!(
                        rack_effect_param_spec(kind, key).is_some(),
                        "{kind:?} seeded {key} has a spec"
                    );
                }
            }
        }
        // Unknown kinds have no invented specs.
        assert!(rack_param_specs_for_wire("futureFx").is_empty());
        assert_eq!(
            rack_effect_param_spec(AudioRackEffectKind::Gain, "nope"),
            None
        );
        assert_eq!(
            rack_effect_param_spec(AudioRackEffectKind::NoiseReduction, "focus"),
            None,
            "focus is a string param, not a numeric spec"
        );

        // Spot-check transcribed web values per editor flavour.
        let mid_freq = rack_effect_param_spec(AudioRackEffectKind::Eq, "midFreq")
            .expect("eq midFreq");
        assert_eq!(mid_freq.label, "Mid frequency");
        assert_eq!(
            (mid_freq.min, mid_freq.max, mid_freq.step, mid_freq.default, mid_freq.unit),
            (200.0, 8000.0, 10.0, 1000.0, "Hz")
        );
        let key_hpf =
            rack_effect_param_spec(AudioRackEffectKind::Compressor, KEY_HPF_PARAM)
                .expect("compressor keyHpf");
        assert_eq!(key_hpf.label, "Key high-pass");
        assert_eq!((key_hpf.min, key_hpf.max, key_hpf.default), (20.0, 2000.0, 20.0));
        let listen = rack_effect_param_spec(AudioRackEffectKind::DeEss, "listen")
            .expect("deEss listen");
        assert!(listen.toggle && listen.is_discrete(), "checkbox flavour");
        let left =
            rack_effect_param_spec(AudioRackEffectKind::InvertPolarity, "left")
                .expect("invertPolarity left");
        assert!(left.toggle && left.default == 1.0);
        let mode =
            rack_effect_param_spec(AudioRackEffectKind::Distortion, "mode")
                .expect("distortion mode");
        assert!(mode.is_select() && mode.is_discrete());
        assert_eq!(mode.options, DISTORTION_MODES.as_slice());
        assert_eq!(mode.max, 2.0);
        let channel_mode =
            rack_effect_param_spec(AudioRackEffectKind::ChannelMap, "mode")
                .expect("channelMap mode");
        assert_eq!(channel_mode.options, CHANNEL_MAP_MODES.as_slice());
        assert_eq!(channel_mode.max, 4.0);
        let stages = rack_effect_param_spec(AudioRackEffectKind::Phaser, "stages")
            .expect("phaser stages");
        assert!(stages.is_discrete() && !stages.toggle && !stages.is_select());
        let gate_threshold =
            rack_effect_param_spec(AudioRackEffectKind::Gate, "threshold")
                .expect("gate threshold");
        assert_eq!((gate_threshold.min, gate_threshold.max), (-80.0, 0.0));
        assert_eq!(
            NOISE_REDUCTION_FOCUS_OPTIONS,
            ["balanced", "speech", "whiteNoise", "music", "heavy", "wind", "hum"]
        );
        assert_eq!(parse_rack_key_source("track:drums"), Some(("track", "drums")));
        assert_eq!(parse_rack_key_source("bus:mix"), Some(("bus", "mix")));
        assert_eq!(parse_rack_key_source("track:"), None);
        assert_eq!(parse_rack_key_source("drums"), None);
        assert!(is_valid_rack_key_source("track:drums"));
        assert!(!is_valid_rack_key_source("bogus"));
    }

    #[test]
    fn param_edits_write_sanitized_values_and_round_trip_through_model() {
        // Slider flavour: clamp on write, default on non-finite.
        let gain_spec = rack_effect_param_spec(AudioRackEffectKind::Gain, "gainDb")
            .expect("gainDb spec");
        let mut gain = make_effect_view(AudioRackEffectKind::Gain, &[]);
        assert_eq!(gain.set_param_f64(gain_spec, 99.0), 24.0, "clamps to max");
        assert_eq!(gain.params.get("gainDb"), Some(&serde_json::json!(24)));
        assert_eq!(gain.param_f64(gain_spec), 24.0);
        assert_eq!(gain.set_param_f64(gain_spec, -99.0), -24.0);
        assert_eq!(gain.set_param_f64(gain_spec, f64::NAN), 0.0, "non-finite -> default");
        assert_eq!(gain.set_param_f64(gain_spec, 3.5), 3.5);
        // Model round trip carries the edited value, and
        // apply_to_model preserves the base slot's automation/extra.
        let mut base = model_effect(&gain.id, "gain", false);
        base.automation = Some(BTreeMap::from([(
            "gainDb".to_string(),
            vec![model::AutomationPoint {
                time: 1.0,
                value: 6.0,
                extra: BTreeMap::new(),
            }],
        )]));
        base.extra = BTreeMap::from([("note".to_string(), serde_json::json!("keep"))]);
        let applied = gain.apply_to_model(&base);
        assert_eq!(applied.params.get("gainDb"), Some(&serde_json::json!(3.5)));
        assert_eq!(applied.automation, base.automation);
        assert_eq!(applied.extra, base.extra);
        assert!(!applied.bypassed, "enabled parity preserved");
        let restored = AudioRackEffectView::from_model(&applied);
        assert_eq!(restored.param_f64(gain_spec), 3.5);
        assert_eq!(restored.to_model().params, applied.params);

        // Discrete rounding: select index and phaser stages.
        let mode_spec =
            rack_effect_param_spec(AudioRackEffectKind::Distortion, "mode")
                .expect("mode spec");
        let mut distortion = make_effect_view(AudioRackEffectKind::Distortion, &[]);
        assert_eq!(distortion.set_param_index(mode_spec, 1), 1);
        assert_eq!(distortion.params.get("mode"), Some(&serde_json::json!(1)));
        assert_eq!(distortion.set_param_f64(mode_spec, 1.6), 2.0, "discrete rounds");
        assert_eq!(distortion.param_index(mode_spec), 2);
        let stages_spec = rack_effect_param_spec(AudioRackEffectKind::Phaser, "stages")
            .expect("stages spec");
        let mut phaser = make_effect_view(AudioRackEffectKind::Phaser, &[]);
        assert_eq!(phaser.set_param_f64(stages_spec, 5.3), 5.0, "web discrete sanitize rounds whole (Math.round), not to step");

        // Checkbox flavour: stored 0/1 round-trips through the model.
        let listen_spec = rack_effect_param_spec(AudioRackEffectKind::DeEss, "listen")
            .expect("listen spec");
        let mut de_ess = make_effect_view(AudioRackEffectKind::DeEss, &[]);
        assert!(!de_ess.param_bool(listen_spec), "seeded off");
        assert!(de_ess.set_param_bool(listen_spec, true));
        assert_eq!(de_ess.params.get("listen"), Some(&serde_json::json!(1)));
        let de_ess_rt = AudioRackEffectView::from_model(&de_ess.to_model());
        assert!(de_ess_rt.param_bool(listen_spec), "toggle survives round trip");
        let left_spec =
            rack_effect_param_spec(AudioRackEffectKind::InvertPolarity, "left")
                .expect("left spec");
        let mut invert = make_effect_view(AudioRackEffectKind::InvertPolarity, &[]);
        assert!(invert.param_bool(left_spec), "seeded on (default 1)");
        assert!(!invert.set_param_bool(left_spec, false));
        assert_eq!(invert.params.get("left"), Some(&serde_json::json!(0)));

        // Text flavour: committed writes validate (web sanitize);
        // drafts store per keystroke and validate on read.
        let mut compressor =
            make_effect_view(AudioRackEffectKind::Compressor, &[]);
        assert_eq!(compressor.key_source(), None, "absent = unkeyed");
        assert!(compressor.set_key_source("track:drums"));
        let comp_rt = AudioRackEffectView::from_model(&compressor.to_model());
        assert_eq!(comp_rt.key_source().as_deref(), Some("track:drums"));
        assert!(!compressor.set_key_source("bogus"), "invalid key rejected");
        assert_eq!(compressor.key_source().as_deref(), Some("track:drums"));
        compressor.set_param_text(KEY_SOURCE_PARAM, "track:");
        assert_eq!(compressor.param_text(KEY_SOURCE_PARAM), "track:");
        assert_eq!(compressor.key_source(), None, "half-typed draft is unkeyed");
        let draft_rack = AudioRackView {
            effects: vec![compressor.clone()],
            volume: None,
            pan: None,
            extra: BTreeMap::new(),
        };
        assert!(
            audio_fx_filter_chain(&draft_rack).is_some_and(|chain| chain.contains("acompressor")),
            "invalid draft key does not suppress the unkeyed segment"
        );
        compressor.set_param_text(KEY_SOURCE_PARAM, "bus:music");
        assert_eq!(compressor.key_source().as_deref(), Some("bus:music"));
        let keyed_rack = AudioRackView {
            effects: vec![compressor.clone()],
            volume: None,
            pan: None,
            extra: BTreeMap::new(),
        };
        assert_eq!(
            audio_fx_filter_chain(&keyed_rack),
            None,
            "valid keyed compressor is skipped by the linear chain"
        );
        assert!(compressor.set_key_source(""), "empty clears to unkeyed");
        assert_eq!(compressor.key_source(), None);
        assert!(!compressor.params.contains_key(KEY_SOURCE_PARAM));

        // String-select flavour: noise focus.
        let mut noise = make_effect_view(AudioRackEffectKind::NoiseReduction, &[]);
        assert_eq!(noise.noise_focus(), "balanced", "web-seeded default");
        assert!(noise.set_noise_focus("speech"));
        let noise_rt = AudioRackEffectView::from_model(&noise.to_model());
        assert_eq!(noise_rt.noise_focus(), "speech");
        assert!(!noise.set_noise_focus("bogus"), "unknown focus rejected");
        assert_eq!(noise.noise_focus(), "speech");
        let bare = AudioRackEffectView::new("fx-n", "noiseReduction", true, BTreeMap::new());
        assert_eq!(bare.noise_focus(), "balanced", "missing focus reads as default");
        assert!(bare.params.is_empty(), "read does not backfill");
    }

    // --- factory repair presets + load hardening (T3042) -------------------

    #[test]
    fn factory_repair_presets_match_web_tables_and_spot_pins() {
        // Web counts per kind (`repair-definitions.ts:58-166`):
        // deHum 4, deClick 3, deClip 2, deEss 4, deReverb 3, gate 2,
        // brickwallLimiter 3, lowPass 3 — 24 total, repair kinds only.
        let expected_counts: [(AudioRackEffectKind, usize); 8] = [
            (AudioRackEffectKind::DeHum, 4),
            (AudioRackEffectKind::DeClick, 3),
            (AudioRackEffectKind::DeClip, 2),
            (AudioRackEffectKind::DeEss, 4),
            (AudioRackEffectKind::DeReverb, 3),
            (AudioRackEffectKind::Gate, 2),
            (AudioRackEffectKind::BrickwallLimiter, 3),
            (AudioRackEffectKind::LowPass, 3),
        ];
        assert_eq!(REPAIR_EFFECT_KINDS.len(), 8);
        for (kind, count) in expected_counts {
            assert!(is_repair_effect_kind(kind), "{kind:?}");
            assert_eq!(rack_repair_presets(kind).len(), count, "{kind:?}");
            assert_eq!(
                rack_repair_presets_for_wire(kind.as_str()),
                rack_repair_presets(kind),
                "{kind:?} wire lookup"
            );
        }
        assert_eq!(rack_repair_preset_count(), 24);
        for kind in AudioRackEffectKind::ALL.iter().copied() {
            if !is_repair_effect_kind(kind) {
                assert!(
                    rack_repair_presets(kind).is_empty(),
                    "{kind:?} has no factory presets"
                );
            }
        }
        assert!(rack_repair_presets_for_wire("futureFx").is_empty());

        // Mirror of web `repair-node.test.ts:42-47`: ids unique per
        // kind, labels present, and every preset value already lies
        // inside its spec (sanitize is the identity on the tables).
        for kind in REPAIR_EFFECT_KINDS {
            let mut ids = std::collections::BTreeSet::new();
            for preset in rack_repair_presets(kind) {
                assert!(ids.insert(preset.id), "{kind:?} duplicate {}", preset.id);
                assert!(!preset.label.is_empty(), "{kind:?}.{}", preset.id);
                assert!(!preset.params.is_empty(), "{kind:?}.{}", preset.id);
                for (key, value) in preset.params {
                    let spec = rack_effect_param_spec(kind, key)
                        .unwrap_or_else(|| panic!("{kind:?}.{} has no spec for {key}", preset.id));
                    assert_eq!(
                        spec.sanitize(*value),
                        *value,
                        "{kind:?}.{} {key}={value} must survive sanitize unchanged",
                        preset.id
                    );
                }
            }
        }

        // Spot pins: one full preset per kind, transcribed from the
        // web tables cited above.
        let find = |kind: AudioRackEffectKind, id: &str| {
            rack_repair_presets(kind)
                .iter()
                .find(|preset| preset.id == id)
                .unwrap_or_else(|| panic!("{kind:?} preset {id}"))
        };
        let hum50w = find(AudioRackEffectKind::DeHum, "hum50w");
        assert_eq!(hum50w.label, "50 Hz, gentle");
        assert_eq!(
            hum50w.params,
            &[
                ("frequency", 50.0),
                ("harmonics", 3.0),
                ("q", 12.0),
                ("depth", 0.8)
            ][..]
        );
        assert_eq!(
            find(AudioRackEffectKind::DeClick, "heavy").params,
            &[("sensitivity", 0.8), ("maxWidth", 32.0)][..]
        );
        assert_eq!(
            find(AudioRackEffectKind::DeClip, "soft").params,
            &[("threshold", -3.0), ("maxRun", 48.0)][..]
        );
        let female = find(AudioRackEffectKind::DeEss, "female");
        assert_eq!(female.label, "Female voice");
        assert_eq!(
            female.params,
            &[
                ("frequency", 7500.0),
                ("bandwidthQ", 1.5),
                ("threshold", -30.0),
                ("ratio", 6.0)
            ][..]
        );
        assert_eq!(
            find(AudioRackEffectKind::DeReverb, "strong").params,
            &[("amount", 0.85), ("rt60", 1.4), ("floor", -24.0)][..]
        );
        assert_eq!(
            find(AudioRackEffectKind::Gate, "tight").params,
            &[
                ("threshold", -40.0),
                ("range", -45.0),
                ("attack", 0.001),
                ("hold", 0.03),
                ("release", 0.08)
            ][..]
        );
        assert_eq!(
            find(AudioRackEffectKind::BrickwallLimiter, "sfx").params,
            &[("ceiling", -3.0), ("release", 0.1)][..]
        );
        assert_eq!(
            find(AudioRackEffectKind::LowPass, "telephone").params,
            &[("frequency", 3400.0), ("slope", 24.0)][..]
        );
        assert_eq!(
            find(AudioRackEffectKind::LowPass, "muffled").label,
            "Muffled (1.2 kHz)"
        );
        assert_eq!(
            find(AudioRackEffectKind::DeHum, "hum60").label,
            "60 Hz mains (US)"
        );
    }

    #[test]
    fn repair_preset_apply_partial_merges_and_clamps_via_setters() {
        // deEss presets list only frequency/bandwidthQ/threshold/ratio:
        // attack/release/listen (and unknown entries) must survive.
        let mut de_ess = make_effect_view(AudioRackEffectKind::DeEss, &[]);
        let spec = |key: &str| {
            rack_effect_param_spec(AudioRackEffectKind::DeEss, key).expect("deEss spec")
        };
        de_ess.set_param_f64(spec("attack"), 0.01);
        de_ess.set_param_f64(spec("release"), 0.2);
        assert!(de_ess.set_param_bool(spec("listen"), true));
        de_ess
            .params
            .insert("custom".to_string(), serde_json::json!("keep"));
        assert!(de_ess.repair_presets().iter().any(|preset| preset.id == "female"));
        assert!(de_ess.apply_repair_preset_by_id("female"));
        assert_eq!(de_ess.param_f64(spec("frequency")), 7500.0);
        assert_eq!(de_ess.param_f64(spec("bandwidthQ")), 1.5);
        assert_eq!(de_ess.param_f64(spec("threshold")), -30.0);
        assert_eq!(de_ess.param_f64(spec("ratio")), 6.0);
        assert_eq!(de_ess.param_f64(spec("attack")), 0.01, "unlisted param kept");
        assert_eq!(de_ess.param_f64(spec("release")), 0.2, "unlisted param kept");
        assert!(de_ess.param_bool(spec("listen")), "unlisted toggle kept");
        assert_eq!(
            de_ess.params.get("custom"),
            Some(&serde_json::json!("keep")),
            "unknown entries untouched"
        );

        // Values still pass through the sanitizing setters: a
        // (hypothetically mis-edited) out-of-range table value clamps.
        let mut synthetic = *de_ess
            .repair_presets()
            .iter()
            .find(|preset| preset.id == "female")
            .expect("female preset");
        synthetic.params = &[("frequency", 999_999.0), ("ratio", 0.0)];
        assert!(de_ess.apply_repair_preset(&synthetic));
        assert_eq!(de_ess.param_f64(spec("frequency")), 12_000.0, "clamped to max");
        assert_eq!(de_ess.param_f64(spec("ratio")), 1.0, "clamped to min");

        // Wrong kind / unknown id / unknown kind: refused, no mutation.
        let mut gate = make_effect_view(AudioRackEffectKind::Gate, &[]);
        let gate_before = gate.clone();
        assert!(!gate.apply_repair_preset_by_id("female"));
        assert!(!gate.apply_repair_preset_by_id("nope"));
        assert_eq!(gate, gate_before);
        let mut unknown =
            AudioRackEffectView::new("fx-x", "futureFx", true, BTreeMap::new());
        assert!(unknown.repair_presets().is_empty());
        assert!(!unknown.apply_repair_preset_by_id("female"));
    }

    #[test]
    fn sanitize_loaded_rack_preset_caps_dedups_clamps_and_preserves() {
        let mut rack = AudioRackView {
            effects: vec![
                AudioRackEffectView::new(
                    "dup",
                    "compressor",
                    true,
                    BTreeMap::from([
                        ("threshold".to_string(), serde_json::json!(999)),
                        ("keyHpf".to_string(), serde_json::json!(9999)),
                        ("keySource".to_string(), serde_json::json!("track:drums")),
                        ("bogusKey".to_string(), serde_json::json!(1)),
                        ("attack".to_string(), serde_json::json!("loud")),
                    ]),
                ),
                AudioRackEffectView::new(
                    "dup",
                    "noiseReduction",
                    true,
                    BTreeMap::from([
                        ("threshold".to_string(), serde_json::json!(-999)),
                        ("focus".to_string(), serde_json::json!("wind")),
                    ]),
                ),
                AudioRackEffectView::new(
                    "dup",
                    "noiseReduction",
                    true,
                    BTreeMap::from([
                        ("threshold".to_string(), serde_json::json!(-30)),
                        ("focus".to_string(), serde_json::json!("bogus")),
                    ]),
                ),
                AudioRackEffectView::new(
                    "fx-c2",
                    "compressor",
                    true,
                    BTreeMap::from([
                        ("threshold".to_string(), serde_json::json!(-20)),
                        ("keySource".to_string(), serde_json::json!("bogus-key")),
                    ]),
                ),
                AudioRackEffectView::new(
                    "fx-g",
                    "gain",
                    true,
                    BTreeMap::from([("gainDb".to_string(), serde_json::json!(99))]),
                ),
                AudioRackEffectView::new(
                    "fx-f",
                    "futureFx",
                    true,
                    BTreeMap::from([
                        ("weird".to_string(), serde_json::json!(9999)),
                        ("label".to_string(), serde_json::json!("keep")),
                    ]),
                ),
            ],
            volume: Some(99.0),
            pan: Some(-99.0),
            extra: BTreeMap::new(),
        };
        for i in 0..8 {
            rack.effects.push(AudioRackEffectView::new(
                format!("pad-{i}"),
                "gain",
                true,
                BTreeMap::from([("gainDb".to_string(), serde_json::json!(0))]),
            ));
        }
        assert_eq!(rack.effects.len(), 14);
        sanitize_loaded_rack_preset(&mut rack);

        // Cap: first 12 slots in order.
        assert_eq!(rack.effects.len(), MAX_RACK_EFFECTS);
        assert_eq!(MAX_RACK_EFFECTS, 12);
        // Dedup: first keeps its id, repeats get `-<index>` appended.
        assert_eq!(rack.effects[0].id, "dup");
        assert_eq!(rack.effects[1].id, "dup-1");
        assert_eq!(rack.effects[2].id, "dup-2");
        let unique: std::collections::BTreeSet<&str> =
            rack.effects.iter().map(|effect| effect.id.as_str()).collect();
        assert_eq!(unique.len(), rack.effects.len(), "ids unique after dedup");
        // Volume/pan clamp into the web ranges.
        assert_eq!(rack.volume, Some(4.0));
        assert_eq!(rack.pan, Some(-1.0));

        // Compressor: spec clamp, unknown key dropped, non-numeric
        // dropped without backfill, valid keySource preserved (the
        // string sanitize_rack_params would have dropped).
        let comp = &rack.effects[0];
        assert_eq!(comp.params.get("threshold"), Some(&serde_json::json!(0)));
        assert_eq!(comp.params.get("keyHpf"), Some(&serde_json::json!(2000)));
        assert_eq!(
            comp.params.get("keySource"),
            Some(&serde_json::json!("track:drums"))
        );
        assert!(!comp.params.contains_key("bogusKey"), "unknown key dropped");
        assert!(!comp.params.contains_key("attack"), "non-numeric dropped, no backfill");
        // Valid focus preserved; invalid focus dropped.
        assert_eq!(
            rack.effects[1].params.get("focus"),
            Some(&serde_json::json!("wind"))
        );
        assert_eq!(
            rack.effects[1].params.get("threshold"),
            Some(&serde_json::json!(-60))
        );
        assert!(
            !rack.effects[2].params.contains_key("focus"),
            "invalid focus dropped"
        );
        // Invalid keySource dropped.
        assert!(!rack.effects[3].params.contains_key("keySource"));
        // Sparse known-kind params are not backfilled with defaults.
        assert_eq!(rack.effects[4].params.len(), 1);
        assert_eq!(
            rack.effects[4].params.get("gainDb"),
            Some(&serde_json::json!(24))
        );
        // Unknown kind: params verbatim, out-of-range value and all.
        assert_eq!(
            rack.effects[5].params,
            BTreeMap::from([
                ("weird".to_string(), serde_json::json!(9999)),
                ("label".to_string(), serde_json::json!("keep")),
            ])
        );

        // Non-finite volume/pan become None.
        let mut non_finite = AudioRackView {
            effects: Vec::new(),
            volume: Some(f64::NAN),
            pan: Some(f64::INFINITY),
            extra: BTreeMap::new(),
        };
        sanitize_loaded_rack_preset(&mut non_finite);
        assert_eq!(non_finite.volume, None);
        assert_eq!(non_finite.pan, None);
    }

    #[test]
    fn rack_preset_load_sanitizes_dirty_file_entry() {
        let dir = rack_preset_temp_dir("load-sanitize");
        let path = dir.join("audio-rack-presets.json");
        let mut dirty = two_effect_preset_rack();
        dirty.volume = Some(99.0);
        dirty.pan = Some(-99.0);
        dirty.effects[0]
            .params
            .insert("lowGain".to_string(), serde_json::json!(999));
        dirty.effects[0]
            .params
            .insert("bogusKey".to_string(), serde_json::json!(1));
        dirty.effects[1].id = dirty.effects[0].id.clone();
        dirty.effects[1]
            .params
            .insert("threshold".to_string(), serde_json::json!(-999));
        dirty.effects[1].params.insert(
            "keySource".to_string(),
            serde_json::json!("bus:music"),
        );
        while dirty.effects.len() < 14 {
            let added = make_effect_view(AudioRackEffectKind::Gain, &dirty.effects);
            dirty.effects.push(added);
        }
        // Save writes the dirty rack verbatim; load must harden it.
        save_rack_preset(&path, "Dirty", &dirty).expect("save dirty preset");
        let loaded = load_rack_preset(&path, "Dirty")
            .expect("load dirty preset")
            .expect("preset present");
        assert_eq!(loaded.rack.effects.len(), MAX_RACK_EFFECTS);
        assert_eq!(loaded.rack.volume, Some(4.0));
        assert_eq!(loaded.rack.pan, Some(-1.0));
        let ids: std::collections::BTreeSet<&str> =
            loaded.rack.effects.iter().map(|effect| effect.id.as_str()).collect();
        assert_eq!(ids.len(), loaded.rack.effects.len(), "duplicate ids deduped");
        assert_eq!(
            loaded.rack.effects[0].params.get("lowGain"),
            Some(&serde_json::json!(24))
        );
        assert!(!loaded.rack.effects[0].params.contains_key("bogusKey"));
        assert_eq!(
            loaded.rack.effects[1].params.get("threshold"),
            Some(&serde_json::json!(-60))
        );
        assert_eq!(
            loaded.rack.effects[1].params.get("keySource"),
            Some(&serde_json::json!("bus:music")),
            "keySource survives load (not sanitize_rack_params)"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- preset format v2 (T3074, T3041 audit P3) ---------------------------

    fn automation_point(time: f64, value: f64) -> model::AutomationPoint {
        model::AutomationPoint {
            time,
            value,
            extra: BTreeMap::new(),
        }
    }

    fn rack_preset_with_automation_and_extra() -> AudioRackView {
        let mut rack = two_effect_preset_rack();
        rack.effects[0].automation = Some(BTreeMap::from([(
            "lowGain".to_string(),
            vec![automation_point(0.5, -3.0), automation_point(2.0, 6.0)],
        )]));
        rack.effects[0].extra =
            BTreeMap::from([("note".to_string(), json!("preset note"))]);
        rack.extra = BTreeMap::from([("vendor".to_string(), json!("keep"))]);
        rack
    }

    #[test]
    fn rack_preset_v1_bare_map_and_bare_list_load_unchanged() {
        // Golden v1 (pre-T3074 writer shape): a bare name -> rack
        // object map, no envelope, no automation/extra keys. It
        // must load byte-compatibly: the new fields default to
        // None/empty and nothing is invented.
        let dir = rack_preset_temp_dir("v1-golden");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("audio-rack-presets.json");
        let golden = r#"{
  "Golden": {
    "effects": [
      {"id": "fx-eq", "kind": "eq", "enabled": true, "params": {"lowGain": 3}},
      {"id": "fx-comp", "kind": "compressor", "enabled": false, "params": {"threshold": -20}}
    ],
    "volume": 1.25,
    "pan": -0.5
  }
}"#;
        std::fs::write(&path, golden).expect("write v1 golden presets");
        assert_eq!(list_rack_presets(&path), Ok(vec!["Golden".to_string()]));
        let loaded = load_rack_preset(&path, "Golden")
            .expect("load v1 golden")
            .expect("golden preset present");
        assert_eq!(loaded.name, "Golden");
        assert_eq!(loaded.rack.effects.len(), 2);
        assert_eq!(loaded.rack.effects[0].kind, "eq");
        assert_eq!(loaded.rack.effects[0].automation, None);
        assert!(loaded.rack.effects[0].extra.is_empty());
        assert!(loaded.rack.extra.is_empty());
        assert_eq!(loaded.rack.volume, Some(1.25));
        assert_eq!(loaded.rack.pan, Some(-0.5));
        assert_eq!(
            loaded.rack.effects[0].params.get("lowGain"),
            Some(&json!(3))
        );

        // v1 bare list: flat and nested entry spellings both read.
        let bare_list = r#"[
  {"name": "Flat", "effects": [{"id": "fx-g", "kind": "gain", "enabled": true, "params": {"gainDb": 3}}], "volume": 1.0, "pan": null},
  {"name": "Nested", "rack": {"effects": [], "volume": null, "pan": null}}
]"#;
        std::fs::write(&path, bare_list).expect("write v1 bare-list presets");
        assert_eq!(
            list_rack_presets(&path),
            Ok(vec!["Flat".to_string(), "Nested".to_string()])
        );
        let flat = load_rack_preset(&path, "Flat")
            .expect("load bare-list flat")
            .expect("flat preset present");
        assert_eq!(flat.rack.effects[0].kind, "gain");
        assert_eq!(flat.rack.volume, Some(1.0));
        let nested = load_rack_preset(&path, "Nested")
            .expect("load bare-list nested")
            .expect("nested preset present");
        assert!(nested.rack.is_empty());

        // The empty bare list is the empty map, not an error.
        std::fs::write(&path, "[]").expect("write empty list presets");
        assert_eq!(load_rack_preset(&path, "Flat"), Ok(None));
        assert_eq!(list_rack_presets(&path), Ok(Vec::<String>::new()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rack_preset_v2_roundtrip_carries_automation_and_extra() {
        let dir = rack_preset_temp_dir("v2-roundtrip");
        let path = dir.join("audio-rack-presets.json");
        let rack = rack_preset_with_automation_and_extra();

        save_rack_preset(&path, "Auto", &rack).expect("save v2 preset");

        // Written shape: the versioned envelope, flat entries.
        let text = std::fs::read_to_string(&path).expect("preset file written");
        let parsed: Value = serde_json::from_str(&text).expect("written file parses");
        assert_eq!(parsed["version"], json!(RACK_PRESETS_FILE_VERSION));
        assert_eq!(RACK_PRESETS_FILE_VERSION, 2);
        let presets = parsed["presets"].as_array().expect("presets is a list");
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0]["name"], json!("Auto"));
        assert_eq!(presets[0]["effects"][0]["kind"], json!("eq"));
        assert_eq!(
            presets[0]["effects"][0]["automation"]["lowGain"][0]["time"],
            json!(0.5)
        );
        assert_eq!(
            presets[0]["effects"][0]["extra"]["note"],
            json!("preset note")
        );
        assert_eq!(presets[0]["extra"]["vendor"], json!("keep"));

        // Round trip: automation lanes + extras verbatim, alongside
        // kind/enabled/params/volume/pan (sanitize keeps all of it).
        let loaded = load_rack_preset(&path, "Auto")
            .expect("load v2 preset")
            .expect("v2 preset present");
        assert_eq!(loaded.rack, rack);

        // Capture path: a panel seeded from a model rack now keeps
        // the model's automation/extra into the saved preset
        // (from_model copies the carriers, T3074).
        let mut model = model_effect("fx-g", "gain", false);
        model.automation = Some(BTreeMap::from([(
            "gainDb".to_string(),
            vec![automation_point(1.0, 6.0)],
        )]));
        model.extra = BTreeMap::from([("note".to_string(), json!("model note"))]);
        let model_rack = model::AudioRack {
            effects: vec![model],
            volume: Some(1.0),
            pan: None,
            extra: BTreeMap::from([("vendor".to_string(), json!("model vendor"))]),
        };
        let mut state = AudioRackPanelState::from_model(&model_rack);
        assert!(state.save_current_preset_to(&path, "From Model"));
        let captured = load_rack_preset(&path, "From Model")
            .expect("load captured preset")
            .expect("captured preset present");
        assert_eq!(
            captured.rack.effects[0].automation,
            model_rack.effects[0].automation
        );
        assert_eq!(
            captured.rack.effects[0].extra,
            model_rack.effects[0].extra
        );
        assert_eq!(captured.rack.extra, model_rack.extra);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rack_preset_newer_version_envelope_is_refused() {
        let dir = rack_preset_temp_dir("v3-refuse");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("audio-rack-presets.json");
        let path_text = path.display().to_string();
        let contents = r#"{"version": 3, "presets": []}"#;
        std::fs::write(&path, contents).expect("write v3 presets");

        // Every operation refuses through the named load error —
        // and nothing rewrites/clobbers the future-version file.
        for err in [
            load_rack_preset(&path, "Auto").expect_err("v3 load must refuse"),
            list_rack_presets(&path).expect_err("v3 list must refuse"),
            save_rack_preset(&path, "Auto", &AudioRackView::default())
                .expect_err("v3 save must refuse"),
            delete_rack_preset(&path, "Auto").expect_err("v3 delete must refuse"),
        ] {
            assert!(err.contains("version 3"), "{err}");
            assert!(err.contains("unsupported"), "{err}");
            assert!(err.contains(&path_text), "{err}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);

        // A supported version with no payload is malformed, not v1.
        std::fs::write(&path, r#"{"version": 2}"#).expect("write payload-less v2");
        let err = load_rack_preset(&path, "Auto").expect_err("payload-less v2 must fail");
        assert!(err.contains("presets"), "{err}");
        assert!(err.contains(&path_text), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rack_preset_apply_restores_automation_and_extra() {
        let dir = rack_preset_temp_dir("v2-apply");
        let path = dir.join("audio-rack-presets.json");
        let rack = rack_preset_with_automation_and_extra();
        save_rack_preset(&path, "Auto", &rack).expect("save v2 preset");

        // Panel apply lands the carriers on the panel rack...
        let mut state = AudioRackPanelState::new(AudioRackView::default());
        assert!(state.apply_rack_preset_from(&path, "Auto"));
        assert_eq!(state.rack, rack);

        // ...and apply_to_model restores them onto a target rack
        // whose same-id slot and rack level carry different values.
        let base = model::AudioRack {
            effects: vec![model::AudioRackEffect {
                id: "fx-eq".to_string(),
                effect_type: "eq".to_string(),
                params: BTreeMap::new(),
                bypassed: false,
                automation: None,
                extra: BTreeMap::new(),
            }],
            volume: Some(1.0),
            pan: None,
            extra: BTreeMap::from([("vendor".to_string(), json!("target"))]),
        };
        let applied = state.apply_to_model(&base);
        assert_eq!(applied.effects[0].automation, rack.effects[0].automation);
        assert_eq!(applied.effects[0].extra, rack.effects[0].extra);
        assert_eq!(applied.extra, rack.extra);

        // A slot carrying no automation/extra (the v1 posture)
        // still preserves the target's, matched by id.
        let mut bare = state.clone();
        bare.rack.effects[0].automation = None;
        bare.rack.effects[0].extra.clear();
        bare.rack.extra.clear();
        let mut target = base.clone();
        target.effects[0].automation = Some(BTreeMap::from([(
            "lowGain".to_string(),
            vec![automation_point(3.0, 9.0)],
        )]));
        target.effects[0].extra =
            BTreeMap::from([("note".to_string(), json!("target note"))]);
        let preserved = bare.apply_to_model(&target);
        assert_eq!(
            preserved.effects[0].automation,
            target.effects[0].automation
        );
        assert_eq!(preserved.effects[0].extra, target.effects[0].extra);
        assert_eq!(preserved.extra, target.extra);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rack_preset_load_filters_dirty_automation_lanes() {
        // T3074 hardening on the v2 path: negative-time points
        // drop, lanes sort by time, empty lanes drop; `extra`
        // values pass through verbatim.
        let dir = rack_preset_temp_dir("v2-dirty-auto");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("audio-rack-presets.json");
        let contents = r#"{"version": 2, "presets": [{"name": "Dirty", "effects": [
          {"id": "fx-g", "kind": "gain", "enabled": true, "params": {"gainDb": 3},
           "automation": {"gainDb": [{"time": 2.0, "value": 6.0}, {"time": -1.0, "value": 9.0}, {"time": 0.5, "value": -3.0}], "emptyLane": []},
           "extra": {"note": "keep", "count": 2}}]}]}"#;
        std::fs::write(&path, contents).expect("write dirty-automation presets");
        let loaded = load_rack_preset(&path, "Dirty")
            .expect("load dirty automation")
            .expect("dirty preset present");
        let lanes = loaded.rack.effects[0]
            .automation
            .clone()
            .expect("lanes survive");
        assert_eq!(lanes.len(), 1, "empty lane dropped: {lanes:?}");
        assert_eq!(
            lanes["gainDb"],
            vec![automation_point(0.5, -3.0), automation_point(2.0, 6.0)]
        );
        assert_eq!(
            loaded.rack.effects[0].extra.get("note"),
            Some(&json!("keep"))
        );
        assert_eq!(loaded.rack.effects[0].extra.get("count"), Some(&json!(2)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn panel_render_repair_preset_picker_no_click_mutates_nothing() {
        // Picker render smoke (headless, the existing panel pattern):
        // enabled repair rows show the picker; a bypassed row hides
        // it with the rest of the editors. No click, no mutation.
        let mut rack = AudioRackView::default();
        for kind in [
            AudioRackEffectKind::DeEss,
            AudioRackEffectKind::Gate,
            AudioRackEffectKind::DeHum,
        ] {
            assert!(rack.add_effect(kind).is_some(), "{kind:?}");
        }
        assert!(rack.set_effect_enabled(2, false), "deHum row bypassed");
        let bypassed = rack.effects[2].clone();
        let mut state = AudioRackPanelState::new(rack);
        let before = state.clone();

        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_audio_rack_panel(ui, &mut state);
                });
            });
        }
        assert_eq!(state, before, "no-click render must not mutate state");

        // Direct row render of the bypassed slot: still no mutation
        // (the picker lives in the enabled-only params expansion).
        let mut bypassed_mut = bypassed.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_audio_rack_effect_row(ui, &mut bypassed_mut);
            });
        });
        assert_eq!(bypassed_mut, bypassed);
    }

    #[test]
    fn panel_multi_clip_mode_defaults_off_and_gates_preset_section_render() {
        assert_eq!(
            MULTI_CLIP_PRESETS_REASON,
            "Chain presets unavailable in multi-clip mode (edits are not saved)"
        );
        let mut state = AudioRackPanelState::from_model(&model_rack());
        assert!(!state.multi_clip_mode, "single-clip default");
        assert!(!state.is_multi_clip_mode());
        state.set_multi_clip_mode(true);
        assert!(state.multi_clip_mode && state.is_multi_clip_mode());
        state.preset_names = vec!["My Rack".to_string()];
        let before = state.clone();

        // Headless render with the gate on: no panic, no mutation
        // (the section renders only the reason label — see
        // render_audio_rack_panel).
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_audio_rack_panel(ui, &mut state);
            });
        });
        assert_eq!(state, before, "gated no-click render must not mutate state");
    }

    #[test]
    fn panel_render_with_seeded_param_editors_no_panic_no_mutation() {
        // Headless render smoke over every control flavour at once:
        // sliders (gain/eq), toggle (deEss listen, invertPolarity),
        // selects (distortion/channelMap modes, noise focus) and the
        // compressor keySource text field — all seeded by add (T2910).
        let mut rack = AudioRackView::default();
        for kind in [
            AudioRackEffectKind::Gain,
            AudioRackEffectKind::Eq,
            AudioRackEffectKind::Compressor,
            AudioRackEffectKind::NoiseReduction,
            AudioRackEffectKind::DeEss,
            AudioRackEffectKind::Distortion,
            AudioRackEffectKind::InvertPolarity,
            AudioRackEffectKind::ChannelMap,
        ] {
            assert!(rack.add_effect(kind).is_some(), "{kind:?}");
            assert!(
                !rack_effect_param_specs(kind).is_empty(),
                "{kind:?} seeded kinds have editors"
            );
        }
        assert!(rack.effects[2].set_key_source("track:drums"));
        assert!(rack.effects[3].set_noise_focus("wind"));
        // One bypassed slot: its row stays collapsed (params kept).
        assert!(rack.set_effect_enabled(0, false));
        let mut state = AudioRackPanelState::new(rack);
        let before = state.clone();

        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_audio_rack_panel(ui, &mut state);
                });
            });
        }
        assert_eq!(state, before, "no-click render must not mutate state");

        // Unknown kind: row renders (no invented controls), params
        // carried verbatim, no panic.
        let mut unknown = AudioRackEffectView::new(
            "fx-x",
            "futureFx",
            true,
            BTreeMap::from([
                ("weird".to_string(), serde_json::json!(1)),
                ("label".to_string(), serde_json::json!("keep")),
            ]),
        );
        let unknown_before = unknown.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_audio_rack_effect_row(ui, &mut unknown);
            });
        });
        assert_eq!(unknown, unknown_before);
    }

    // --- rack view / panel state for a track -------------------------------
    //
    // Fixtures mirror `effects::project_with_tracks` (effects.rs
    // T1996 tests): a minimal `ProjectFile` built around the given
    // main-timeline tracks, whose racks come from the `model_rack()`
    // fixture above.

    fn track_with_rack(id: &str, audio_rack: Option<model::AudioRack>) -> model::Track {
        model::Track {
            id: id.to_string(),
            track_type: model::TrackType::Audio,
            mode: Some("standard".to_string()),
            role: None,
            name: id.to_string(),
            clips: Vec::new(),
            transitions: Vec::new(),
            locked: false,
            hidden: false,
            muted: false,
            solo: false,
            sync_lock: None,
            solo_safe: None,
            group_id: None,
            audio_rack,
            plugin_rack: None,
            output: None,
            automation: None,
            automation_mode: None,
            sends: None,
            surround_pan: None,
            extra: BTreeMap::new(),
        }
    }

    fn project_with_tracks_for_rack(tracks: Vec<model::Track>) -> model::ProjectFile {
        model::ProjectFile {
            version: model::SCHEMA_VERSION.to_string(),
            minimum_reader_version: None,
            capabilities: None,
            project: model::Project {
            linked_compositions: None,
                multicam_sources: Vec::new(),
                masks: Vec::new(),
                id: "project-1".to_string(),
                name: "Project".to_string(),
                created_at: 111,
                modified_at: 222,
                settings: model::ProjectSettings {
                    width: 640,
                    height: 480,
                    frame_rate: 24.0,
                    sample_rate: 44_100,
                    channels: 1,
                    channel_layout: None,
                    working_color_space: None,
                    sequence_color_space: None,
                    color_management: None,
                    aces_output: None,
                    ocio: None,
                    graphics_white_nits: None,
                    start_timecode: None,
                    pixel_aspect_ratio: None,
                    field_order: None,
                    vr: None,
                    extra: BTreeMap::new(),
                },
                media_library: model::MediaLibrary {
                    items: Vec::new(),
                    ingest_preset: None,
                    desktop_ingest: None,
                    extra: BTreeMap::new(),
                },
                timeline: model::Timeline {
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
                },
                text_clips: None,
                shape_clips: None,
                svg_clips: None,
                sticker_clips: None,
                sequences: None,
                active_sequence_id: None,
                open_sequence_ids: None,
                compound_clips: None,
                nested_instances: None,
                motion_compositions: None,
                motion_instances: None,
                generated_shaders: None,
                graphic_instances: None,
                bins: None,
                smart_bins: None,
                capabilities: None,
                minimum_reader_version: None,
                extra: BTreeMap::new(),
            },
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn rack_for_track_returns_intact_rack_and_preserves_bypass() {
        let project = project_with_tracks_for_rack(vec![track_with_rack(
            "track-1",
            Some(model_rack()),
        )]);
        let before = project.clone();

        // Rack intact: same conversion as rack_view_from_model /
        // AudioRackView::from_model over the model_rack() fixture —
        // effects in order (ids/kinds/params), volume and pan.
        let expected_view = rack_view_from_model(&model_rack());
        let view = rack_view_for_track(&project, "track-1").expect("track-1 has a rack");
        assert_eq!(view, expected_view);
        assert_eq!(view, AudioRackView::from_model(&model_rack()));
        assert_eq!(view.len(), 2);
        assert_eq!(view.effects[0].id, "fx-eq");
        assert_eq!(view.effects[0].kind, "eq");
        assert_eq!(view.effects[0].params, model_rack().effects[0].params);
        assert_eq!(view.effects[1].id, "fx-comp");
        assert_eq!(view.effects[1].kind, "compressor");
        assert_eq!(view.effects[1].params, model_rack().effects[1].params);
        assert_eq!(view.volume, Some(1.25));
        assert_eq!(view.pan, Some(-0.5));

        // Bypassed stays bypassed: enabled is exactly !bypassed,
        // never inverted, in both entry points and back to the model.
        assert!(view.effects[0].enabled && !view.effects[0].is_bypassed());
        assert!(!view.effects[1].enabled);
        assert!(view.effects[1].is_bypassed() && view.effects[1].bypassed());
        assert!(!view.to_model().effects[0].bypassed);
        assert!(view.to_model().effects[1].bypassed);
        assert_eq!(view.apply_to_model(&model_rack()), model_rack());

        // Panel-state form: same rack, menu closed.
        let state =
            rack_panel_state_for_track(&project, "track-1").expect("track-1 has a rack");
        assert_eq!(state, AudioRackPanelState::from_model(&model_rack()));
        assert_eq!(state.rack, view);
        assert!(!state.is_add_menu_open() && !state.add_menu_open);
        assert!(state.rack.effects[1].is_bypassed(), "bypass preserved");

        // Pure lookup: the project is untouched.
        assert_eq!(project, before);
    }

    #[test]
    fn rack_for_track_finds_second_track_padded_ids_and_first_duplicate() {
        let mut second_rack = model_rack();
        second_rack.volume = Some(0.5);
        second_rack.pan = Some(0.25);
        second_rack.effects[0].id = "fx-second".to_string();

        let project = project_with_tracks_for_rack(vec![
            track_with_rack("track-1", Some(model_rack())),
            track_with_rack("track-2", Some(second_rack.clone())),
            track_with_rack("  track-padded  ", Some(model_rack())),
        ]);

        // Second track found (not the first), via both entry points.
        let view = rack_view_for_track(&project, "track-2").expect("second track");
        assert_eq!(view, rack_view_from_model(&second_rack));
        assert_eq!(view.volume, Some(0.5));
        assert_eq!(view.pan, Some(0.25));
        assert_eq!(view.effects[0].id, "fx-second");
        assert_eq!(
            rack_panel_state_for_track(&project, "track-2").expect("second track")
                .rack,
            view
        );

        // Padded query matches the trimmed stored id.
        assert_eq!(
            rack_view_for_track(&project, "  track-2\t"),
            Some(view.clone())
        );
        assert_eq!(
            rack_panel_state_for_track(&project, "\ntrack-2 "),
            Some(AudioRackPanelState::from_model(&second_rack))
        );

        // Stored ids are trimmed for comparison too, so a padded
        // stored id is found by its unpadded (and padded) spelling.
        let padded_view = rack_view_from_model(&model_rack());
        assert_eq!(
            rack_view_for_track(&project, "track-padded"),
            Some(padded_view.clone())
        );
        assert_eq!(
            rack_view_for_track(&project, "  track-padded  "),
            Some(padded_view)
        );

        // Duplicate ids: the first track wins for both entry points.
        let mut dup_second = model_rack();
        dup_second.volume = Some(9.9);
        dup_second.pan = Some(0.9);
        dup_second.effects[0].id = "fx-dup-second".to_string();
        let duplicated = project_with_tracks_for_rack(vec![
            track_with_rack("track-dup", Some(model_rack())),
            track_with_rack("track-dup", Some(dup_second)),
        ]);
        let dup_view = rack_view_for_track(&duplicated, "track-dup").expect("dup track");
        assert_eq!(dup_view, rack_view_from_model(&model_rack()));
        assert_eq!(dup_view.volume, Some(1.25));
        assert_eq!(dup_view.effects[0].id, "fx-eq", "not the second duplicate");
        assert_eq!(
            rack_panel_state_for_track(&duplicated, "track-dup")
                .expect("dup track")
                .rack,
            dup_view
        );

        // First match wins even when it has no rack: the lookup does
        // not fall through to the second duplicate.
        let dup_rackless_first = project_with_tracks_for_rack(vec![
            track_with_rack("track-dup", None),
            track_with_rack("track-dup", Some(model_rack())),
        ]);
        assert_eq!(rack_view_for_track(&dup_rackless_first, "track-dup"), None);
        assert_eq!(
            rack_panel_state_for_track(&dup_rackless_first, "track-dup"),
            None
        );
    }

    #[test]
    fn rack_for_track_blank_missing_case_mismatch_and_missing_rack_are_none() {
        let project = project_with_tracks_for_rack(vec![
            // Blank stored ids are present to prove a blank query
            // matches nothing — not even them.
            track_with_rack("", Some(model_rack())),
            track_with_rack("   ", Some(model_rack())),
            track_with_rack("track-1", Some(model_rack())),
            track_with_rack("track-no-rack", None),
        ]);

        for blank in ["", "   ", "\t\n"] {
            assert_eq!(
                rack_view_for_track(&project, blank),
                None,
                "query {blank:?}"
            );
            assert_eq!(
                rack_panel_state_for_track(&project, blank),
                None,
                "query {blank:?}"
            );
        }
        // ...while a non-blank query still finds the real track past
        // the blank-id entries.
        assert!(rack_view_for_track(&project, "track-1").is_some());

        // Missing tracks (and an empty timeline) are None.
        for missing in ["missing", "track-2"] {
            assert_eq!(rack_view_for_track(&project, missing), None, "{missing}");
            assert_eq!(
                rack_panel_state_for_track(&project, missing),
                None,
                "{missing}"
            );
        }
        let empty = project_with_tracks_for_rack(vec![]);
        assert_eq!(rack_view_for_track(&empty, "track-1"), None);
        assert_eq!(rack_panel_state_for_track(&empty, "track-1"), None);

        // Comparison is case-sensitive (after trimming both sides).
        for casing in ["TRACK-1", "Track-1"] {
            assert_eq!(rack_view_for_track(&project, casing), None, "{casing}");
            assert_eq!(
                rack_panel_state_for_track(&project, casing),
                None,
                "{casing}"
            );
        }

        // Track present but audio_rack is None: None, both entry points.
        assert_eq!(rack_view_for_track(&project, "track-no-rack"), None);
        assert_eq!(rack_panel_state_for_track(&project, "track-no-rack"), None);

        // Sequences' timelines are not searched: a track that exists
        // only inside a sequence does not resolve.
        let mut seq_only = project_with_tracks_for_rack(vec![]);
        let seq_source = project_with_tracks_for_rack(vec![track_with_rack(
            "seq-track",
            Some(model_rack()),
        )]);
        let seq_settings = seq_only.project.settings.clone();
        let seq_timeline = seq_source.project.timeline.clone();
        seq_only.project.sequences = Some(vec![model::Sequence {
            id: "seq-1".to_string(),
            name: "Sequence 1".to_string(),
            settings: seq_settings,
            timeline: seq_timeline,
            in_point: None,
            out_point: None,
            color: None,
            bin_id: None,
            source_track_ids: None,
            created_at: 0,
            modified_at: 0,
            extra: BTreeMap::new(),
        }]);
        assert_eq!(rack_view_for_track(&seq_only, "seq-track"), None);
        assert_eq!(rack_panel_state_for_track(&seq_only, "seq-track"), None);
    }

    // --- rack view / panel state for master --------------------------------

    fn project_with_master_rack(
        master_audio_rack: Option<model::AudioRack>,
    ) -> model::ProjectFile {
        let mut project = project_with_tracks_for_rack(vec![]);
        project.project.timeline.master_audio_rack = master_audio_rack;
        project
    }

    #[test]
    fn rack_for_master_returns_intact_master_rack_and_preserves_bypass() {
        // A track rack with different volume/pan is present to prove
        // the master lookups read the timeline master rack, not a
        // track's rack.
        let mut track_rack = model_rack();
        track_rack.volume = Some(9.9);
        track_rack.pan = Some(0.9);
        track_rack.effects[0].id = "fx-track".to_string();

        let mut project = project_with_master_rack(Some(model_rack()));
        project
            .project
            .timeline
            .tracks
            .push(track_with_rack("track-1", Some(track_rack.clone())));
        let before = project.clone();

        // Rack intact: same conversion as rack_view_from_model /
        // AudioRackView::from_model over the model_rack() fixture —
        // effects in order (ids/kinds/params), volume and pan.
        let expected_view = rack_view_from_model(&model_rack());
        let view = rack_view_for_master(&project).expect("master rack");
        assert_eq!(view, expected_view);
        assert_eq!(view, AudioRackView::from_model(&model_rack()));
        assert_eq!(view.len(), 2);
        assert_eq!(view.effects[0].id, "fx-eq");
        assert_eq!(view.effects[0].kind, "eq");
        assert_eq!(view.effects[0].params, model_rack().effects[0].params);
        assert_eq!(view.effects[1].id, "fx-comp");
        assert_eq!(view.effects[1].kind, "compressor");
        assert_eq!(view.effects[1].params, model_rack().effects[1].params);
        assert_eq!(view.volume, Some(1.25));
        assert_eq!(view.pan, Some(-0.5));

        // Not the track rack.
        assert_eq!(
            rack_view_for_track(&project, "track-1"),
            Some(rack_view_from_model(&track_rack))
        );

        // Bypassed stays bypassed: enabled is exactly !bypassed,
        // never inverted, in both entry points and back to the model.
        assert!(view.effects[0].enabled && !view.effects[0].is_bypassed());
        assert!(!view.effects[1].enabled);
        assert!(view.effects[1].is_bypassed() && view.effects[1].bypassed());
        assert!(!view.to_model().effects[0].bypassed);
        assert!(view.to_model().effects[1].bypassed);
        assert_eq!(view.apply_to_model(&model_rack()), model_rack());

        // Panel-state form: same rack, menu closed.
        let state = rack_panel_state_for_master(&project).expect("master rack");
        assert_eq!(state, AudioRackPanelState::from_model(&model_rack()));
        assert_eq!(state.rack, view);
        assert!(!state.is_add_menu_open() && !state.add_menu_open);
        assert!(state.rack.effects[1].is_bypassed(), "bypass preserved");

        // Pure lookup: the project is untouched.
        assert_eq!(project, before);
    }

    #[test]
    fn rack_for_master_missing_master_rack_is_none() {
        // Explicit None master: no fabricated rack, both entry points.
        let project = project_with_master_rack(None);
        assert_eq!(rack_view_for_master(&project), None);
        assert_eq!(rack_panel_state_for_master(&project), None);

        // The default fixture (master_audio_rack: None) likewise.
        let default_fixture = project_with_tracks_for_rack(vec![]);
        assert_eq!(rack_view_for_master(&default_fixture), None);
        assert_eq!(rack_panel_state_for_master(&default_fixture), None);

        // No fallback: a track rack present in the timeline does not
        // become the master rack when the master rack is None.
        let mut with_track_rack = project_with_master_rack(None);
        with_track_rack
            .project
            .timeline
            .tracks
            .push(track_with_rack("track-1", Some(model_rack())));
        assert!(rack_view_for_track(&with_track_rack, "track-1").is_some());
        assert_eq!(rack_view_for_master(&with_track_rack), None);
        assert_eq!(rack_panel_state_for_master(&with_track_rack), None);
    }

    #[test]
    fn master_panel_state_round_trips_seed_write_back_single_target() {
        // T3105 (T3041 audit P5): the mixer-window master host
        // seeds via `rack_panel_state_for_master` and writes back
        // via `apply_to_model` — the same snapshot/differ pair the
        // inspector track host uses. Master is a single fixed
        // target: the seeded state carries the multi-clip gate
        // OFF, so the chain Presets section stays live.
        let mut rack = model_rack();
        rack.effects[0].automation = Some(BTreeMap::from([(
            "gainDb".to_string(),
            vec![automation_point(1.5, 6.0)],
        )]));
        rack.effects[0].extra =
            BTreeMap::from([("note".to_string(), serde_json::json!("keep me"))]);
        let project = project_with_master_rack(Some(rack.clone()));

        let mut state = rack_panel_state_for_master(&project).expect("master rack");
        assert!(
            !state.is_multi_clip_mode(),
            "master seed is single-target: multi-clip gate stays off"
        );
        // Untouched seed is differ-clean through apply_to_model
        // (the canonicalization the app differ compares with).
        assert_eq!(state.apply_to_model(&rack), rack);

        // Edit (toggle slot 0) writes back preserving slot
        // automation/extra and the rack-level extra.
        assert!(state.toggle_effect_enabled(0));
        let applied = state.apply_to_model(&rack);
        assert!(applied.effects[0].bypassed, "toggle landed as bypassed");
        assert_eq!(applied.effects[0].automation, rack.effects[0].automation);
        assert_eq!(applied.effects[0].extra, rack.effects[0].extra);
        assert_eq!(applied.effects[1], rack.effects[1], "untouched slot intact");
        assert_eq!(applied.extra, rack.extra, "rack-level extra preserved");
        assert_eq!(applied.volume, rack.volume);
        assert_eq!(applied.pan, rack.pan);

        // Absent carrier seeds the empty default (the host creates
        // the rack on a differing write-back, never on seed alone):
        // applying the untouched empty seed onto an empty base is
        // the empty rack, gate still off.
        let empty_state =
            rack_panel_state_for_master(&project_with_master_rack(None))
                .unwrap_or_default();
        assert!(!empty_state.is_multi_clip_mode());
        assert!(empty_state.rack.is_empty());
    }

    #[test]
    fn master_panel_render_smoke_seeded_state_no_mutation_gate_off() {
        // T3105: headless render smoke over a master-seeded panel
        // state (the state the mixer window's master section
        // hosts): no panic, gate off (Presets section live), and a
        // no-click render mutates nothing.
        let project = project_with_master_rack(Some(model_rack()));
        let mut state = rack_panel_state_for_master(&project).expect("master rack");
        state.preset_names = vec!["My Rack".to_string()];
        let before = state.clone();

        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_audio_rack_panel(ui, &mut state);
                });
            });
        }
        assert_eq!(state, before, "no-click master render must not mutate state");
        assert!(!state.is_multi_clip_mode());
    }
}
