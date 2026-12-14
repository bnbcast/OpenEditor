//! Audio rack display panel (T559): effect rows (name, kind, enabled
//! checkbox, bypass) and an add-effect menu, as pure view state over
//! [`crate::model::AudioRack`] / [`crate::model::AudioRackEffect`].
//!
//! **State only — no DSP.** This module runs no audio processing: no
//! nodes, filters, worklets or export wiring. The panel (and the
//! [`STATE_ONLY_NOTE`] it shows) edits rack state in place only. When
//! the preview/export audio path lands, feed it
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
//! | `AudioRack.effects` / `volume` / `pan` | [`AudioRackView`] fields, same names |
//!
//! `AudioRackEffect` has no name or enabled field in the model: the
//! display name is the kind's core label (see
//! [`AudioRackEffectKind::label`]) and "enabled" is exactly
//! `!bypassed` — there is deliberately only one stored bool in the
//! view, so the enabled checkbox and the bypass toggle can never
//! disagree. Unknown kinds (the model type is an open `String` union)
//! are preserved verbatim: their name falls back to the raw kind
//! string and [`AudioRackEffectView::known_kind`] returns `None`.
//! `automation` / `extra` are not edited here and survive a round
//! trip through [`AudioRackEffectView::apply_to_model`] (same pattern
//! as `captions.rs`); [`AudioRackEffectView::to_model`] mints a fresh
//! effect with empty `automation`/`extra`.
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
//! parameter defaults are *not* ported: effects added from the menu
//! carry empty `params`.
//!
//! Wire-up in the app crate: hold an [`AudioRackPanelState`] (seeded
//! with [`AudioRackPanelState::from_model`] from a track's
//! `audio_rack` or the timeline's `master_audio_rack`), call
//! [`render_audio_rack_panel`] each frame, and convert back with
//! [`AudioRackPanelState::apply_to_model`] when saving/applying:
//!
//! ```ignore
//! egui::SidePanel::right("audio_rack_panel").show(ctx, |ui| {
//!     audio_rack::render_audio_rack_panel(ui, &mut self.audio_rack);
//! });
//! let model_rack = self.audio_rack.apply_to_model(original_rack);
//! ```

use std::collections::BTreeMap;

use egui::{Button, Ui};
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
/// from the model and carried back unchanged (no per-kind parameter
/// editing in this prototype).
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
        }
    }

    /// View from a persistence-model effect (copies id/kind/params;
    /// `enabled = !bypassed`).
    pub fn from_model(effect: &model::AudioRackEffect) -> Self {
        Self {
            id: effect.id.clone(),
            kind: effect.effect_type.clone(),
            enabled: !effect.bypassed,
            params: effect.params.clone(),
        }
    }

    /// Fresh persistence-model effect for this slot: `bypassed =
    /// !enabled`, `automation: None`, `extra` empty. Prefer
    /// [`Self::apply_to_model`] when editing an existing slot so its
    /// automation/extra survive.
    pub fn to_model(&self) -> model::AudioRackEffect {
        model::AudioRackEffect {
            id: self.id.clone(),
            effect_type: self.kind.clone(),
            params: self.params.clone(),
            bypassed: !self.enabled,
            automation: None,
            extra: BTreeMap::new(),
        }
    }

    /// Clone `base` with id/kind/params/enabled overwritten from this
    /// view (`bypassed = !enabled`); `automation` and `extra` are
    /// preserved, so `view.apply_to_model(original) == original`
    /// whenever the view came from `original` and was not edited.
    pub fn apply_to_model(&self, base: &model::AudioRackEffect) -> model::AudioRackEffect {
        let mut effect = base.clone();
        effect.id = self.id.clone();
        effect.effect_type = self.kind.clone();
        effect.params = self.params.clone();
        effect.bypassed = !self.enabled;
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

/// A fresh, enabled view for `kind` with empty `params`, minted
/// against `existing` so its id is unique among current slots.
/// Per-kind default params are not ported (see the module docs).
/// Pure.
pub fn make_effect_view(
    kind: AudioRackEffectKind,
    existing: &[AudioRackEffectView],
) -> AudioRackEffectView {
    AudioRackEffectView {
        id: unique_effect_id(kind.as_str(), existing),
        kind: kind.as_str().to_string(),
        enabled: true,
        params: BTreeMap::new(),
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
}

impl AudioRackView {
    /// View from a persistence-model rack (effects converted in order).
    pub fn from_model(rack: &model::AudioRack) -> Self {
        Self {
            effects: effect_views_from_model(&rack.effects),
            volume: rack.volume,
            pan: rack.pan,
        }
    }

    /// Fresh persistence-model rack: effects via
    /// [`AudioRackEffectView::to_model`], `extra` empty. Prefer
    /// [`Self::apply_to_model`] when editing an existing rack.
    pub fn to_model(&self) -> model::AudioRack {
        model::AudioRack {
            effects: self.effects.iter().map(AudioRackEffectView::to_model).collect(),
            volume: self.volume,
            pan: self.pan,
            extra: BTreeMap::new(),
        }
    }

    /// Model rack with this view's effects/volume/pan, preserving
    /// `base.extra` and — per slot, matched by id — each base
    /// effect's `automation`/`extra` (see
    /// [`AudioRackEffectView::apply_to_model`]). Slots the base does
    /// not have are minted fresh; base slots absent from the view are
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
            extra: base.extra.clone(),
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

    /// Append a fresh enabled effect of `kind` (empty params, unique
    /// id) and return it. `None` — rack unchanged — when the rack is
    /// already at [`MAX_RACK_EFFECTS`].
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

// ---------------------------------------------------------------------------
// Panel state (rack + add-effect menu)
// ---------------------------------------------------------------------------

/// State for the audio rack panel prototype: the rack being edited
/// and whether the add-effect menu (the known-kind list) is open.
/// Menu state lives here — not in egui temporaries — so the list
/// stays open across frames until the panel closes it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioRackPanelState {
    /// Rack under edit.
    pub rack: AudioRackView,
    /// Whether the add-effect menu (known-kind list) is showing.
    pub add_menu_open: bool,
}

impl AudioRackPanelState {
    /// Panel state over `rack`, add-effect menu closed.
    pub fn new(rack: AudioRackView) -> Self {
        Self {
            rack,
            add_menu_open: false,
        }
    }

    /// Panel state seeded from a persistence-model rack.
    pub fn from_model(rack: &model::AudioRack) -> Self {
        Self::new(AudioRackView::from_model(rack))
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
// Panel rendering (state only — see module docs)
// ---------------------------------------------------------------------------

/// Render one effect row: enabled checkbox, display name, raw kind
/// in parentheses, and a Bypass toggle (highlighted while bypassed).
/// Both controls drive the same underlying toggle
/// (`enabled` / `!bypassed`), so they always agree. Mutates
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
}

/// Render the audio rack panel into an existing `ui`: heading, the
/// state-only note, one row per effect (`No effects` when empty),
/// stored volume/pan when the model carries them, and the
/// add-effect menu — an `Add effect` button toggling a list of
/// every known kind (label + wire string); choosing one appends an
/// enabled effect and closes the menu. The add button is disabled
/// at [`MAX_RACK_EFFECTS`]. Mutates `state` in place (state only,
/// no DSP, no project wiring).
pub fn render_audio_rack_panel(ui: &mut Ui, state: &mut AudioRackPanelState) {
    ui.heading("Audio Rack");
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
        // Fresh-effect semantics: no automation/extra minted.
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

        // Fresh to_model drops rack/per-slot extras but keeps data.
        let fresh = view.to_model();
        assert!(fresh.extra.is_empty());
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
        assert!(added.params.is_empty(), "per-kind defaults not ported");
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

        // to_model delegates to the rack view's fresh conversion.
        let fresh = state.to_model();
        assert!(fresh.extra.is_empty());
        assert!(!fresh.effects[1].bypassed);
    }
}
