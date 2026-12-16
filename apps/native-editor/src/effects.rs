//! Effects panel (T530): brightness / contrast / saturation / blur
//! state, egui sliders, and pure ffmpeg filter-string builders.
//!
//! Editing mutates [`EffectState`] in place. [`build_eq_filter`] builds
//! one state's filter fragment; [`ffmpeg_filter_chain`] joins a slice
//! of states (in slice order) into one export-time `-vf` value.
//! Neither is wired into any argv yet (see "Export wiring gap" below),
//! and there is no preview-time application: the native preview
//! uploads raw decoded frames as egui textures with no
//! shader/colour-correction path, and the adjustments are not fed
//! into the preview grab filter either — so they are export-only
//! (v1) and not visible in preview. [`EffectState::to_preview_adjust_params`]
//! remains available for a future shader-style
//! `[brightness, contrast, saturation]` triple.
//!
//! Mapping to ffmpeg `eq` units (the web editor's normalised units are
//! brightness `-1..=1`, contrast/saturation `0..=3`; here the neutral
//! centred UI ranges map linearly onto the `eq` defaults):
//!
//! | UI field      | UI range    | ffmpeg `eq` value        |
//! |---------------|-------------|--------------------------|
//! | `brightness`  | `-100..=100`| `brightness / 100` (`-1..=1`, default `0`) |
//! | `contrast`    | `-100..=100`| `1 + contrast / 100` (`0..=2`, default `1`) |
//! | `saturation`  | `-100..=100`| `1 + saturation / 100` (`0..=2`, default `1`) |
//! | `blur_px`     | `0..=100`   | `gblur=sigma=<blur_px>` (1:1, px sigma) |
//!
//! There is deliberately no hue field, so [`build_eq_filter`] never emits
//! a `hue=` segment; saturation lives in `eq=saturation=..`. A hue-rotation
//! slider (ffmpeg `hue=h=<degrees>`) is future work alongside a `hue`
//! field.
//!
//! Export chain ([`ffmpeg_filter_chain`]): each enabled, non-neutral
//! [`EffectState`] contributes its [`build_eq_filter`] fragment, in
//! slice order, joined with `,`; disabled/neutral states contribute
//! nothing, and an empty result is `None`. Blur reuses the existing
//! `blur_px` -> `gblur=sigma=` mapping (the field is defined 1:1 as
//! the `gblur` sigma — see the table above), not a divergent
//! `boxblur=` token. There are no fields/kinds for grayscale, sepia,
//! invert, vignette, hue, grain or sharpen in [`EffectState`], so
//! they are unsupported and skipped by construction: the chain never
//! emits `hue=s=0`, a sepia `colorchannelmixer=` matrix, `negate`, or
//! `vignette=`. (Greyscale is approximated the existing way:
//! `saturation = -100` -> `eq` `saturation=0`.) Likewise
//! [`EffectState`] has no raw/custom filter-string field, so there is
//! deliberately no passthrough helper for one.
//!
//! Chroma-key dedupe (T2720, Option B — deliberately chroma-less):
//! [`EffectState`] has no chroma-key field and this module never
//! teaches itself the `"chromaKey"` model kind, because chroma key
//! already has exactly two renderers and a third here would
//! double-render: (1) export — `export.rs`'s extractor resolves
//! each clip's effective key onto `ExportClipSpec::chroma_key`
//! (first `"chromaKey"` effect synthesised from its web params,
//! else the typed `Clip.chroma_key`; a disabled effect shadows
//! typed settings to `None` — effect-over-typed precedence, the
//! same rule `inspector.rs`'s green-screen seeding uses) and its
//! per-input chains splice the `colorkey=` segment after crop and
//! before `scale=`; (2) preview — `preview.rs`'s
//! `PreviewPane::chroma_key` field, spliced at the same
//! crop→chroma→scale point in the grab/pump chains. The global
//! effects chain built here is the wrong place for a key by
//! construction: export appends it after the `scale=` segment on
//! the whole-export chain (the app threads every clip's seeded
//! state into one slice), so a `colorkey=` segment here would key
//! at the wrong resolution, apply across clips it does not belong
//! to, and run a second time after the per-clip/spec segment.
//! Hence [`effect_state_from_model`] returns `None` for
//! `"chromaKey"` (an explicit arm, not a fallthrough accident), no
//! builder in this file ever emits `colorkey=`/`despill=`, and
//! [`model_effects_from_state`] never writes a `"chromaKey"`
//! effect — editing chroma belongs to the inspector green-screen
//! section (typed field), and the web-params spelling stays an
//! export-extractor synthesis input only. If a future integrator
//! wants panel-owned chroma state, it must first remove/gate the
//! export extractor synthesis and the preview pane field (the
//! dedupe rule is single-renderer-per-surface, typed/effect
//! resolved once at seed time), not merely add a field here.
//!
//! Preview cache keying (T1109 Phase 1): [`effects_fingerprint`]
//! (alias [`effects_chain_fingerprint`]) is a deterministic FNV-1a
//! hash of the canonical [`ffmpeg_filter_chain`] string, and
//! [`has_visible_effects`] mirrors whether that chain exists. An
//! integrator wiring preview grab-with-effects must fold the
//! fingerprint into `preview.rs`'s cache-dedupe key (its
//! `RequestKey` tuple — see the [`effects_fingerprint`] docs);
//! neither helper by itself makes the preview pane apply effects.
//!
//! Presets ([`EFFECT_PRESETS`]): a small starter library of
//! single-purpose [`EffectState`] values (see [`apply_preset`] /
//! [`preset_by_name`]), offered as a picker row in
//! [`render_effects_panel`]. There is deliberately no "Warm" preset:
//! there is no warmth/hue field, so every name describes only the
//! brightness/contrast/saturation/blur actually set. The set fields
//! of the sourced presets are copied from the richer
//! `color::LOOK_PRESETS` library (30 looks) — this list is a curated
//! subset of its values, not a parallel invention: `Vivid`'s contrast
//! `15` / saturation `40` are Vibrant's, `Mono`'s saturation `-100`
//! is B&W Classic's, `Muted`'s saturation `-40` is Muted's, `Soft
//! Blur`'s sigma `1.5` is Soft Glow's `blur_px`, `Dark Moody` mirrors
//! Moody's brightness / contrast, and `Faded` is Faded Film's
//! brightness / contrast / saturation. Fields a preset does not set
//! stay neutral (the counterpart's other fields are omitted, not
//! diverged); `Bright` and `Neutral` have no color counterpart and
//! are effects-only. Compile-time derivation from `color::LOOK_PRESETS`
//! is not used: `color::LookPreset::to_effect_state` is not a
//! `const fn`, so [`EFFECT_PRESETS`] remains hand-written literals
//! whose alignment is guarded by a test against `color::LOOK_PRESETS`.
//! Note `color::apply_preset` takes a
//! `color::LookPreset` while this module's namesake [`apply_preset`]
//! takes an [`EffectPreset`] — qualify call sites accordingly.
//!
//! Standalone JSON persistence ([`effects_to_json`] /
//! [`effects_from_json`], plus the thin [`save_effects_to_path`] /
//! [`load_effects_from_path`] file wrappers): a pretty-printed JSON
//! array of objects with exactly the keys `brightness`, `contrast`,
//! `saturation`, `blur_px` (numbers in the slider units above) and
//! `enabled` (bool). This is a *standalone* format for persisting a
//! bare `&[EffectState]` slice — it is deliberately NOT the
//! project-file wire format of `Clip.effects` (`crate::model::Clip`),
//! which is a `Vec` of generic `Effect` entries
//! (`{id, type, params, enabled}`, e.g. a `"brightness"` effect
//! carrying `params.value`), not [`EffectState`]-shaped records; the
//! explicit translation between the two shapes is
//! [`effect_state_from_model`] / [`effect_states_from_model`] /
//! [`model_effects_from_state`] (T1372, mapping table on the first of
//! those), plus the by-clip-id lookup [`effect_state_for_clip`]
//! (T1996) that finds a clip in a project file and folds its bridged
//! states into one seeding [`EffectState`]. [`EffectState`] derives no serde traits
//! (only `Clone`/`Debug`/`PartialEq`), so these helpers build/parse
//! `serde_json::Value` manually rather than adding a derive: missing
//! keys fall back to the neutral [`EffectState::default`] values,
//! unknown keys are ignored, wrong-typed values are an `Err` naming
//! the entry index, and every loaded entry is
//! [`EffectState::sanitize`]d. Saving sanitizes a copy of each state
//! (the input is never mutated), so non-finite values serialize as
//! neutral `0` rather than failing.
//!
//! User-preset persistence (T1742, migration 3.6.1 presets
//! persistence gap): presets were previously built-in only —
//! [`EFFECT_PRESETS`] is a static table of [`EffectPreset`] values
//! whose `&'static str` name/description cannot hold a name loaded
//! from disk, and there was no user-preset storage (nor any serde
//! derive on [`EffectState`] to reuse — see above). User presets are
//! therefore a separate owned wrapper, [`UserEffectPreset`]
//! (`name: String` + `state: EffectState`), persisted as a pretty
//! JSON array of `{"name", "state"}` objects (the nested `state`
//! reusing the standalone keys above) at [`user_presets_path`] via
//! [`save_user_presets`] / [`load_user_presets`], with
//! [`upsert_user_preset`] / [`remove_user_preset`] as the in-memory
//! by-name editing operations. Built-in and user presets remain
//! separate collections (nothing here merges, shadows or persists
//! the built-ins); an integrator loads/saves around its own
//! preset-editing UI — this section is pure file IO plus Vec ops,
//! with no panel wiring.
//!
//! Preset search/filter (T1781, AUDIT-EFFECTS-36 §3.6.1):
//! [`filter_effect_presets`] is a pure case-insensitive substring
//! filter over the built-in [`EFFECT_PRESETS`] names +
//! descriptions (a blank/whitespace query returns every preset),
//! and [`search_effect_presets`] is the same name-substring search
//! over user presets ([`UserEffectPreset`]), returning matching
//! indices (blank returns every index). [`EffectPreset`] has no
//! `category` field (only `name`/`description`/`state`) and
//! [`UserEffectPreset`] has no description/category either (only
//! `name`/`state`), so no `effect_preset_categories` helper is
//! provided — a taxonomy would have to be invented, not read from
//! the data. Panel search-box wiring is an app follow-up:
//! [`render_effects_panel`] takes only `&mut EffectState` and this
//! file has no panel-state struct to hold query text (adding a
//! field to [`EffectState`] would break its many exhaustive
//! literals in this file, which do not all use `..Default`), so
//! the integrator owns a query `String` in its own UI state and
//! calls these helpers per frame.
//!
//! Clip entry/exit animation builders (T1667, migration 3.6.2
//! partial): pure [`ClipAnimation`] / [`animation_progress`] /
//! [`sample_animation`] / [`animation_filter_chain`] helpers for the
//! web entry-animation presets `fade`, `slide-left`, `slide-right`,
//! `zoom-in`, `zoom-out` (canonical names: `CLIP_ANIMATION_PRESETS`
//! in `apps/web/src/services/clip-entry-exit-animation.ts`; other web
//! presets — `slide-up`/`slide-down`, `rotate`, `blur`, `iris-*` —
//! are outside this partial subset and map to no
//! [`ClipAnimationKind`]). Entry sampling mirrors the web
//! `generateKeyframes` entry semantics (fade opacity `0 -> base`,
//! slides from one frame-width off-position, `zoom-in` scale
//! `0.3 -> 1`, `zoom-out` scale `1.8 -> 1`, zooms also fading
//! opacity). The export builder is an honest subset: only entry
//! `Fade` emits ffmpeg (`fade=t=in:st=0:d=…`); slide/zoom kinds
//! return `None` (a faithful ffmpeg form would need per-clip
//! overlay/crop/zoompan time expressions) and an exit fade cannot
//! be timed from [`ClipAnimation`] alone (it carries no clip
//! duration or side), so neither is faked. Model mapping
//! deliberately does not exist: `model::Clip` has an
//! `emphasis_animation` field but its `EmphasisAnimation` shape
//! (kinds `pulse`/`shake`/… with speed/intensity/loop) is a
//! different domain from the entry kinds, and `model::Clip` has
//! no `entry_animation`/`exit_animation` fields (those exist only
//! on `model::SVGClip` as unported `GraphicAnimation` values);
//! mapping either would coerce kinds.
//!
//! Export wiring gap (honest status): no export builder accepts this
//! chain today. `editor-core`'s `build_args` hardcodes
//! `-vf scale=out_color_matrix=bt709:out_range=tv` and reads no
//! vf/filter key from its ctx/settings, and the native `export.rs`
//! argv builder hardcodes the same `-vf`. An integrator must add an
//! extra-vf option there (e.g. append `,<chain>` after the `scale=`
//! segment) before export actually applies these effects; passing
//! the chain through the current ctx would be silently ignored.
//!
//! Wire-up in the app crate: hold an `EffectState` field and, inside any
//! panel/window, call [`render_effects_panel`]:
//!
//! ```ignore
//! egui::SidePanel::right("effects_panel").show(ctx, |ui| {
//!     effects::render_effects_panel(ui, &mut self.effects);
//! });
//! ```

use egui::{RichText, Slider, Ui};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Minimum brightness / contrast / saturation slider value.
pub const MIN_ADJUSTMENT: f32 = -100.0;
/// Maximum brightness / contrast / saturation slider value.
pub const MAX_ADJUSTMENT: f32 = 100.0;
/// Minimum blur, in px (no blur).
pub const MIN_BLUR_PX: f32 = 0.0;
/// Maximum blur, in px (matches the web blur effect's `radius: 0..=100`).
pub const MAX_BLUR_PX: f32 = 100.0;

/// Clamp a brightness/contrast/saturation slider value into `-100..=100`.
///
/// Non-finite input falls back to the neutral `0.0`.
pub fn clamp_adjustment(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_ADJUSTMENT, MAX_ADJUSTMENT)
    } else {
        0.0
    }
}

/// Clamp a brightness value into `-100..=100` (see [`clamp_adjustment`]).
pub fn clamp_brightness(value: f32) -> f32 {
    clamp_adjustment(value)
}

/// Clamp a contrast value into `-100..=100` (see [`clamp_adjustment`]).
pub fn clamp_contrast(value: f32) -> f32 {
    clamp_adjustment(value)
}

/// Clamp a saturation value into `-100..=100` (see [`clamp_adjustment`]).
pub fn clamp_saturation(value: f32) -> f32 {
    clamp_adjustment(value)
}

/// Clamp a blur radius into `0..=100` px.
///
/// Non-finite input falls back to no blur (`0.0`).
pub fn clamp_blur_px(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_BLUR_PX, MAX_BLUR_PX)
    } else {
        0.0
    }
}

/// Brightness / contrast / saturation / blur adjustments for one clip.
///
/// Slider units are centred percent-style points: the three adjustments
/// run `-100..=100` with `0` neutral, `blur_px` runs `0..=100` with `0`
/// neutral. [`Self::default`] is the neutral, enabled state.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectState {
    /// Brightness adjustment, `-100..=100` (`0` neutral).
    pub brightness: f32,
    /// Contrast adjustment, `-100..=100` (`0` neutral).
    pub contrast: f32,
    /// Saturation adjustment, `-100..=100` (`0` neutral; `-100` greyscale).
    pub saturation: f32,
    /// Gaussian blur radius in px, `0..=100` (`0` neutral). Used 1:1 as
    /// the ffmpeg `gblur` sigma.
    pub blur_px: f32,
    /// Master on/off switch; when `false` every adjustment is inert
    /// ([`build_eq_filter`] returns `None`, preview params are neutral).
    pub enabled: bool,
}

impl Default for EffectState {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        }
    }
}

impl EffectState {
    /// Create a neutral, enabled state (same as [`Self::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamp every numeric field into its valid range in place.
    ///
    /// Non-finite values fall back to neutral (`0.0`); `enabled` is
    /// left untouched.
    pub fn sanitize(&mut self) {
        self.brightness = clamp_brightness(self.brightness);
        self.contrast = clamp_contrast(self.contrast);
        self.saturation = clamp_saturation(self.saturation);
        self.blur_px = clamp_blur_px(self.blur_px);
    }

    /// Restore the neutral defaults, including `enabled = true`.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// `[brightness, contrast, saturation]` packed in ffmpeg `eq` units
    /// (see the module mapping table), for later `vf`/`eq` or preview
    /// shader use. Blur is not packed here — it only appears in
    /// [`build_eq_filter`] as `gblur`.
    ///
    /// Values are sanitized on the fly (the struct is not mutated); a
    /// disabled state packs the neutral `[0.0, 1.0, 1.0]` regardless of
    /// the stored slider values.
    pub fn to_preview_adjust_params(&self) -> [f32; 3] {
        if !self.enabled {
            return [0.0, 1.0, 1.0];
        }
        [
            clamp_brightness(self.brightness) / 100.0,
            1.0 + clamp_contrast(self.contrast) / 100.0,
            1.0 + clamp_saturation(self.saturation) / 100.0,
        ]
    }
}

/// Sanitize `state` in place: the free-function form of
/// [`EffectState::sanitize`] (T1865), for call sites that prefer a
/// plain function over the method.
///
/// Every numeric field is clamped to the range the
/// [`ffmpeg_filter_chain`] builder documents and maps from (the
/// builder sanitizes a copy internally via [`build_eq_filter`], so
/// this helper is for callers mutating a state, not required inside
/// the builder):
/// - `brightness`: `-100..=100` ([`MIN_ADJUSTMENT`]..=[`MAX_ADJUSTMENT`];
///   builder maps `/100` to ffmpeg `eq` `-1..=1`), non-finite -> `0.0`;
/// - `contrast`: `-100..=100` ([`MIN_ADJUSTMENT`]..=[`MAX_ADJUSTMENT`];
///   builder maps `1 + /100` to `eq` `0..=2`), non-finite -> `0.0`;
/// - `saturation`: `-100..=100` ([`MIN_ADJUSTMENT`]..=[`MAX_ADJUSTMENT`];
///   builder maps `1 + /100` to `eq` `0..=2`), non-finite -> `0.0`;
/// - `blur_px`: `0..=100` ([`MIN_BLUR_PX`]..=[`MAX_BLUR_PX`]; builder
///   emits `gblur=sigma=<blur_px>` 1:1), non-finite -> `0.0`.
///
/// `enabled` has no invalid value and is left untouched. Idempotent:
/// sanitizing an already-sanitized state changes nothing.
pub fn sanitize_effect_state(state: &mut EffectState) {
    state.sanitize();
}

/// One named starter preset: a display name, a one-line description of
/// the adjustments it actually makes, and the [`EffectState`] values to
/// apply (see [`EFFECT_PRESETS`]).
#[derive(Clone, Debug, PartialEq)]
pub struct EffectPreset {
    /// Display / lookup name, e.g. `"Vivid"`, `"Soft Blur"`.
    pub name: &'static str,
    /// What the preset changes, in terms of the real fields only
    /// (there is no warmth/hue field to claim).
    pub description: &'static str,
    /// The adjustments to copy into a state on apply. Every built-in
    /// preset is already in range for each field
    /// (brightness/contrast/saturation `-100..=100`, `blur_px`
    /// `0..=100`) and `enabled: true`; [`apply_preset`] sanitizes the
    /// copy regardless, mirroring `color::LookPreset::to_effect_state`.
    pub state: EffectState,
}

/// Built-in starter effect presets (8), in panel display order.
///
/// Each sets only the fields its name implies and leaves the rest
/// neutral (`0`); every state is `enabled: true` and in range:
///
/// | preset | brightness | contrast | saturation | blur_px |
/// |--------|-----------:|---------:|-----------:|--------:|
/// | Vivid | 0 | +15 | +40 | 0 |
/// | Muted | 0 | 0 | −40 | 0 |
/// | Mono | 0 | 0 | −100 | 0 |
/// | Soft Blur | 0 | 0 | 0 | 1.5 |
/// | Bright | +25 | 0 | 0 | 0 |
/// | Dark Moody | −15 | +25 | 0 | 0 |
/// | Faded | +8 | −18 | −20 | 0 |
/// | Neutral | 0 | 0 | 0 | 0 |
///
/// `Mono` is greyscale the existing way — saturation `-100` maps to
/// ffmpeg `eq` `saturation=0` (see [`build_eq_filter`]); no `hue=` or
/// grayscale filter token is ever emitted. There is no "Warm" preset:
/// [`EffectState`] has no warmth/hue field, so warm-sounding looks are
/// deliberately not invented here.
///
/// Sourced subset of `color.rs`: every preset below that has a color
/// counterpart sets exactly the counterpart's values for the fields
/// it sets, and leaves the rest neutral (a simplified slice of the
/// look, not a divergent value):
///
/// - `Vivid` ← `Vibrant` (`color-vibrant`): contrast `15`, saturation
///   `40` (Vibrant's brightness `5` omitted);
/// - `Muted` ← `Muted` (`color-muted`): saturation `-40` (brightness
///   `5` / contrast `-5` omitted);
/// - `Mono` ← `B&W Classic` (`color-bw-classic`): saturation `-100`
///   (contrast `10` omitted);
/// - `Soft Blur` ← `Soft Glow` (`stylized-soft-glow`): `blur_px` `1.5`
///   (brightness `15` / contrast `-15` / saturation `-10` omitted —
///   the name stays `Soft Blur` because this preset remains blur-only,
///   unlike the full Soft Glow look; both use the same `blur_px`
///   field, so the sigma value is directly comparable);
/// - `Dark Moody` ← `Moody` (`mood-moody`): brightness `-15`,
///   contrast `+25` (saturation `-25` omitted);
/// - `Faded` ← `Faded Film` (`vintage-faded-film`): brightness `+8`,
///   contrast `-18`, saturation `-20` (all of its `eq` fields).
///
/// `Bright` and `Neutral` have no `color::LOOK_PRESETS` counterpart
/// and are effects-panel-only. Deriving [`EFFECT_PRESETS`] from
/// `color::LOOK_PRESETS` at compile time is not possible without
/// changing `color.rs`: `LookPreset::to_effect_state` is not a
/// `const fn` (it sanitizes via non-const helpers), so the values are
/// copied here and kept aligned by the alignment test in this module.
/// An integrator wanting one preset catalogue should source these
/// names from `color.rs` rather than extend both lists in parallel.
///
/// This is a `static`, not a `const`: every use of a `const` slice is
/// inlined and may be materialized as a distinct promoted static, so
/// pointers returned by [`preset_by_name`] need not be
/// `std::ptr::eq` to pointers taken from a separately iterated
/// `const` copy (holds on some toolchains but not, e.g., in Linux
/// CI). A `static` has one canonical address, so all lookups
/// return pointers into the same table.
pub static EFFECT_PRESETS: &'static [EffectPreset] = &[
    EffectPreset {
        name: "Vivid",
        description: "More saturation and contrast",
        state: EffectState {
            brightness: 0.0,
            contrast: 15.0,
            saturation: 40.0,
            blur_px: 0.0,
            enabled: true,
        },
    },
    EffectPreset {
        name: "Muted",
        description: "Less saturation for a softer palette",
        state: EffectState {
            brightness: 0.0,
            contrast: 0.0,
            // Aligned to color.rs `Muted` (`color-muted`) saturation
            // -40; its brightness 5 / contrast -5 stay omitted (slice).
            saturation: -40.0,
            blur_px: 0.0,
            enabled: true,
        },
    },
    EffectPreset {
        name: "Mono",
        description: "Black and white (saturation -100)",
        state: EffectState {
            brightness: 0.0,
            contrast: 0.0,
            saturation: -100.0,
            blur_px: 0.0,
            enabled: true,
        },
    },
    EffectPreset {
        name: "Soft Blur",
        description: "Gaussian blur (sigma 1.5 px)",
        state: EffectState {
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            // Aligned to color.rs `Soft Glow` (`stylized-soft-glow`)
            // blur_px 1.5 (same `blur_px` field, so directly
            // comparable); its eq fields stay omitted (blur-only slice).
            blur_px: 1.5,
            enabled: true,
        },
    },
    EffectPreset {
        name: "Bright",
        description: "Brighter image (+25 brightness)",
        state: EffectState {
            brightness: 25.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        },
    },
    EffectPreset {
        name: "Dark Moody",
        description: "Darker, higher contrast",
        state: EffectState {
            // Aligned to color.rs `Moody` (`mood-moody`) brightness
            // -15 / contrast 25; its saturation -25 stays omitted.
            brightness: -15.0,
            contrast: 25.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        },
    },
    EffectPreset {
        name: "Faded",
        description: "Washed-out, low-contrast look",
        state: EffectState {
            // Aligned to color.rs `Faded Film` (`vintage-faded-film`)
            // brightness 8 / contrast -18 / saturation -20.
            brightness: 8.0,
            contrast: -18.0,
            saturation: -20.0,
            blur_px: 0.0,
            enabled: true,
        },
    },
    EffectPreset {
        name: "Neutral",
        description: "No adjustments (all values neutral)",
        state: EffectState {
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        },
    },
];

/// The built-in preset called `name`, if any.
///
/// Lookup trims surrounding whitespace and ignores ASCII case, so
/// `"vivid"`, `"VIVID"` and `"  Vivid  "` all find `Vivid` (and
/// `"soft blur"` finds `Soft Blur`); empty/whitespace-only input and
/// unknown names (including `"Warm"` — there is no warmth preset)
/// return `None`.
pub fn preset_by_name(name: &str) -> Option<&'static EffectPreset> {
    let needle = name.trim();
    if needle.is_empty() {
        return None;
    }
    EFFECT_PRESETS
        .iter()
        .find(|preset| preset.name.eq_ignore_ascii_case(needle))
}

/// Names of every built-in preset, in [`EFFECT_PRESETS`] (panel
/// display) order.
pub fn preset_names() -> Vec<&'static str> {
    EFFECT_PRESETS.iter().map(|preset| preset.name).collect()
}

/// Number of built-in presets (T2034): exactly
/// `EFFECT_PRESETS.len()`.
///
/// This is the static built-in table count — the counterpart of
/// [`preset_names`], whose length it equals. User presets are
/// excluded: for the owned user-preset slice see
/// [`user_preset_count`] (T1959), which counts only that slice and
/// never the built-in [`EFFECT_PRESETS`] table. Pure: no state is
/// read or mutated beyond the static table.
pub fn builtin_preset_count() -> usize {
    EFFECT_PRESETS.len()
}

/// Index of the built-in preset called `name`, if any (T2093).
///
/// The index counterpart of [`preset_by_name`]: matching mirrors it
/// exactly — trims surrounding whitespace and ignores ASCII case,
/// so `"vivid"`, `"VIVID"` and `"  Vivid  "` all find `Vivid` (and
/// `"soft blur"` finds `Soft Blur`); empty/whitespace-only input
/// and unknown names (including `"Warm"` — there is no warmth
/// preset) return `None`. The returned index is into
/// [`EFFECT_PRESETS`] (panel display order), equivalently
/// [`preset_names`], so `Some(i)` holds exactly when
/// `preset_by_name(name)` returns `EFFECT_PRESETS.get(i)`.
///
/// Implemented via [`preset_names`] rather than a second scan of
/// [`EFFECT_PRESETS`] so the two lookups cannot drift apart: the
/// names compared are precisely those [`preset_names`] exposes, in
/// the same order. Pure: no state is read or mutated beyond the
/// static table.
pub fn builtin_preset_index_by_name(name: &str) -> Option<usize> {
    let needle = name.trim();
    if needle.is_empty() {
        return None;
    }
    preset_names()
        .iter()
        .position(|preset_name| preset_name.eq_ignore_ascii_case(needle))
}

/// The built-in preset at `index`, if any (T2121).
///
/// The index-to-preset counterpart of [`builtin_preset_index_by_name`]
/// and [`preset_by_name`]: for a valid `index`, the returned preset
/// is `EFFECT_PRESETS.get(index)` — the same canonical entry those
/// lookups return — standing at [`EFFECT_PRESETS`] (panel display)
/// order position `index`, so `index` corresponds exactly to
/// `preset_names()[index]`. Valid indices are
/// `0..EFFECT_PRESETS.len()` (equivalently `0..builtin_preset_count()`).
///
/// Out-of-range indices — `EFFECT_PRESETS.len()` itself and any
/// larger value, including `usize::MAX` — return `None` rather than
/// panicking, via slice `get`. Pure: no state is read or mutated
/// beyond the static table.
pub fn builtin_preset_at(index: usize) -> Option<&'static EffectPreset> {
    EFFECT_PRESETS.get(index)
}

/// Built-in presets whose name or description contains `query`,
/// in [`EFFECT_PRESETS`] (panel display) order (T1781,
/// AUDIT-EFFECTS-36 §3.6.1).
///
/// The query is trimmed and matched as a case-insensitive
/// substring (Unicode-lowercased on both sides) against each
/// preset's `name` and its `description` — e.g. `"VIVID"` and
/// `"  vivid "` find `Vivid`, and `"gaussian"` finds `Soft Blur`
/// via its description alone. A blank/whitespace-only query
/// matches everything (all of [`EFFECT_PRESETS`]); a query with no
/// match returns an empty `Vec`. The returned references point
/// into the static [`EFFECT_PRESETS`] table (the same canonical
/// entries [`preset_by_name`] returns). Pure: no rendering, and no
/// state is read or mutated.
///
/// There is deliberately no `effect_preset_categories` companion:
/// [`EffectPreset`] has no `category` field (only
/// `name`/`description`/`state`), so any category list would be
/// an invented taxonomy rather than data read from the presets.
///
/// Panel search-box wiring is an app follow-up: the caller owns
/// the query text (e.g. a `String` bound to an egui text edit in
/// its own UI state) and calls this per frame;
/// [`render_effects_panel`] takes only `&mut EffectState` and has
/// no query storage of its own (see the module docs).
pub fn filter_effect_presets(query: &str) -> Vec<&'static EffectPreset> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return EFFECT_PRESETS.iter().collect();
    }
    EFFECT_PRESETS
        .iter()
        .filter(|preset| {
            preset.name.to_lowercase().contains(&needle)
                || preset.description.to_lowercase().contains(&needle)
        })
        .collect()
}

/// Apply `preset` to `state` in place.
///
/// Overwrite semantics (no merging, mirroring
/// `color::apply_preset`): every field of `state` is replaced with
/// the preset's — a preset with `blur_px: 0` clears any previously
/// applied blur, and fields the preset leaves neutral reset to `0` —
/// then `enabled` is forced to `true` (so a preset clicked while the
/// effects are toggled off still takes effect, like the built-in
/// presets whose states are all `enabled: true`), and the result is
/// sanitized into the field ranges. Pure preset data in, mutated
/// state out; no rendering or export wiring.
pub fn apply_preset(state: &mut EffectState, preset: &EffectPreset) {
    *state = preset.state.clone();
    state.enabled = true;
    state.sanitize();
}

/// Format a finite ffmpeg numeric value compactly: up to 4 decimal
/// places, trailing zeros (and a bare dot) trimmed, `-0` normalised to
/// `0`. E.g. `0.25`, `1.2`, `0.7`, `2`, `-1`.
fn format_ffmpeg_number(value: f32) -> String {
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

/// Build the ffmpeg video-filter fragment for `state`, e.g.
/// `"eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4"`.
///
/// Pure: `state` is sanitized on a copy, never mutated. Returns `None`
/// when the state is disabled or fully neutral. Otherwise emits an
/// `eq=` segment listing only the non-neutral `eq` parameters (default
/// parameters are omitted, mirroring ffmpeg's own defaults) and/or a
/// `gblur=sigma=<blur_px>` segment when `blur_px > 0`, joined with `,`
/// so the result can sit inside a `-vf` chain. No `hue=` segment is
/// ever emitted — there is no hue field (see the module docs) — and
/// likewise no chroma-key segment: there is no chroma field, by the
/// T2720 dedupe rule (see the module docs).
pub fn build_eq_filter(state: &EffectState) -> Option<String> {
    if !state.enabled {
        return None;
    }
    let mut clean = state.clone();
    clean.sanitize();
    let params = clean.to_preview_adjust_params();

    let mut eq_parts: Vec<String> = Vec::new();
    if clean.brightness != 0.0 {
        eq_parts.push(format!(
            "brightness={}",
            format_ffmpeg_number(params[0])
        ));
    }
    if clean.contrast != 0.0 {
        eq_parts.push(format!("contrast={}", format_ffmpeg_number(params[1])));
    }
    if clean.saturation != 0.0 {
        eq_parts.push(format!(
            "saturation={}",
            format_ffmpeg_number(params[2])
        ));
    }

    let mut segments: Vec<String> = Vec::new();
    if !eq_parts.is_empty() {
        segments.push(format!("eq={}", eq_parts.join(":")));
    }
    if clean.blur_px > 0.0 {
        segments.push(format!(
            "gblur=sigma={}",
            format_ffmpeg_number(clean.blur_px)
        ));
    }

    if segments.is_empty() {
        None
    } else {
        Some(segments.join(","))
    }
}

/// Build one export-time ffmpeg `-vf` chain from a slice of effect
/// states, e.g.
/// `"eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4,eq=saturation=1.5"`.
///
/// Deterministic: states contribute in slice order, each via
/// [`build_eq_filter`] (so the mapping, the slider clamps —
/// brightness `-100..=100` -> `eq` `-1..=1`, contrast -> `0..=2`,
/// saturation -> `0..=2`, within ffmpeg `eq`'s `0..=3` saturation
/// range, blur `0..=100` -> `gblur=sigma=` — and the `%.4f`-trimmed
/// formatting are exactly the single-state builder's), joined with
/// `,`. Disabled or fully neutral states contribute nothing (their
/// values are inert; kinds with no [`EffectState`] field —
/// grayscale, sepia, invert, vignette, hue, grain, sharpen — are
/// unsupported and never emitted), and the result is `None` when
/// nothing remains, including for an empty slice. Pure: the slice
/// is never mutated.
///
/// Chroma key is excluded by construction (T2720 Option B, see the
/// module docs): no state carries it, so this chain never emits
/// `colorkey=`/`despill=` — the per-clip spec segment (export)
/// and the preview pane field are the sole renderers, and
/// emitting here would double-render after the `scale=` segment
/// this chain is appended behind.
///
/// Export-only v1: no preview-time application exists (see the
/// module docs), and no export argv builder accepts the chain yet —
/// `editor-core`'s `build_args` (and the native `export.rs` builder)
/// hardcode `-vf scale=out_color_matrix=bt709:out_range=tv` with no
/// vf/filter ctx key, so an integrator must wire the chain in there
/// (e.g. appended after that `scale=` segment) for it to apply.
pub fn ffmpeg_filter_chain(effects: &[EffectState]) -> Option<String> {
    let segments: Vec<String> = effects
        .iter()
        .filter_map(|state| build_eq_filter(state))
        .collect();
    if segments.is_empty() {
        None
    } else {
        Some(segments.join(","))
    }
}

/// Human-readable preview of the export filter chain for `effects`,
/// for showing the user exactly what will be appended at export.
///
/// When [`ffmpeg_filter_chain`] yields a chain, the chain is returned
/// verbatim — it is a `-vf` fragment only (see [`ffmpeg_filter_chain`]:
/// no `scale=` segment or other export `-vf` prefix is fabricated
/// here), so the panel displays precisely the fragment an integrator
/// appends after the export builder's own `scale=…` segment. When
/// there is no chain (empty, all-disabled, or all-neutral slice) the
/// text is exactly `"No effects (passthrough)"`.
pub fn chain_preview_text(effects: &[EffectState]) -> String {
    match ffmpeg_filter_chain(effects) {
        Some(chain) => chain,
        None => "No effects (passthrough)".to_string(),
    }
}

/// [`chain_preview_text`] for the single state held by the effects
/// panel (`render_effects_panel` edits one [`EffectState`], not a
/// slice), treating it as a one-element slice.
pub fn chain_preview_text_for_state(state: &EffectState) -> String {
    chain_preview_text(std::slice::from_ref(state))
}

/// FNV-1a 64 offset basis (fixed forever, so hashes are stable).
const FNV1A64_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
/// FNV-1a 64 prime (fixed forever, so hashes are stable).
const FNV1A64_PRIME: u64 = 0x100000001b3;

/// Feed `bytes` into a running FNV-1a 64 hash starting at `hash`:
/// per byte, xor then multiply by `FNV1A64_PRIME` (wrapping).
fn fnv1a64_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV1A64_PRIME);
    }
    hash
}

/// FNV-1a 64 hash of `bytes` from `FNV1A64_OFFSET_BASIS`. The
/// empty input hashes to the offset basis itself.
fn fnv1a64(bytes: &[u8]) -> u64 {
    fnv1a64_update(FNV1A64_OFFSET_BASIS, bytes)
}

/// Stable cache-key fingerprint of `effects` for the preview
/// grab-with-effects path (T1109 Phase 1): an FNV-1a 64 hash of the
/// canonical applied filter chain.
///
/// Hash input: the [`ffmpeg_filter_chain`] string, or `""` when the
/// chain is `None`. That string is already the canonical
/// per-effect form — each contributing state's [`build_eq_filter`]
/// fragment carries its kind tokens (`eq=` / `gblur=`; [`EffectState`]
/// has no separate kind field) and its non-neutral parameters in
/// the builder's fixed `brightness`/`contrast`/`saturation` order,
/// numbered by the existing `format_ffmpeg_number` helper
/// (`%.4f` trimmed, `-0` normalised — the file's compact
/// numeric formatting), with fragments joined `,` in slice order.
/// Hashing the chain (rather than raw struct fields) is what makes
/// the required equivalences hold:
///
/// - an empty slice, all-disabled, all-neutral, and
///   sanitize-to-neutral (e.g. non-finite) slices all fingerprint
///   exactly like `&[]` — the FNV offset basis — and agree with
///   [`has_visible_effects`] being `false`;
/// - a parameter change flips the fingerprint exactly when it
///   changes the formatted chain a preview grab would apply (a
///   change below `format_ffmpeg_number` resolution, or clamped
///   away by sanitizing, yields the identical grab argv, so it
///   correctly does not bust the cache);
/// - effect order matters exactly when it matters to the chain:
///   swapping two contributing states changes the chain string and
///   the fingerprint, while swapping/inserting inert
///   (disabled/neutral) states changes neither.
///
/// Determinism: FNV-1a with the fixed constants above is identical
/// across calls, processes, runs and releases. `std`'s
/// `DefaultHasher` is deliberately not used: its algorithm/output
/// carry no cross-release stability guarantee, so it cannot back a
/// cache key that must compare equal across restarts. This is a
/// dedupe fingerprint, not a security hash.
///
/// Integrator note (`preview.rs`): fold this into the pane's
/// dedupe key, e.g. widen `type RequestKey = (PathBuf, i64, u32,
/// u32);` to a 5-tuple with a trailing `u64` set to
/// `crate::effects::effects_fingerprint(effects)` inside
/// `request_key` (threading the same `effects` slice through to
/// `spawn_grab` / `grab_frame_rgba_with_effects` — the two must be
/// the same slice or the key will lie). Keeping the
/// `PathBuf`/`frame_index`-based leading fields preserves the
/// existing key semantics; prefer that over [`preview_request_key`]
/// there, since the pane's path is not lossy UTF-8. The fingerprint
/// alone does not make the pane apply effects — the grab call
/// itself must go through the effects-aware path (an empty
/// fingerprint means the plain grab's argv is already correct;
/// see [`has_visible_effects`]).
pub fn effects_fingerprint(effects: &[EffectState]) -> u64 {
    fnv1a64(
        ffmpeg_filter_chain(effects)
            .as_deref()
            .unwrap_or_default()
            .as_bytes(),
    )
}

/// Alias of [`effects_fingerprint`]: the same FNV-1a hash of the
/// [`ffmpeg_filter_chain`] string, under the name for call sites
/// that think in terms of the applied chain. The two functions
/// always return equal values for equal inputs (one delegates to
/// the other), so either may be folded into a preview cache key.
pub fn effects_chain_fingerprint(effects: &[EffectState]) -> u64 {
    effects_fingerprint(effects)
}

/// Whether `effects` contributes any visible filter segment:
/// exactly `ffmpeg_filter_chain(effects).is_some()`.
///
/// `false` for empty, all-disabled, all-neutral and
/// sanitize-to-neutral slices (all of which fingerprint like
/// `&[]`), and `true` as soon as one state emits an
/// `eq=`/`gblur=` fragment.
/// Integrators may use it to choose the plain preview grab over
/// the effects grab (their argv is identical when this is `false`).
pub fn has_visible_effects(effects: &[EffectState]) -> bool {
    ffmpeg_filter_chain(effects).is_some()
}

/// Whether the filter chain for the single `state` is active
/// (T1943): `state.enabled && build_eq_filter(state).is_some()`.
///
/// Uses the existing single-state builder [`build_eq_filter`] rather
/// than the slice builder [`ffmpeg_filter_chain`] — which takes
/// `&[EffectState]` — so no `state.clone()` in a one-element slice
/// is needed; the result equals
/// `ffmpeg_filter_chain(std::slice::from_ref(state)).is_some()`
/// (the slice form documented on [`effect_chain_is_active_for`]),
/// because the chain is just the slice's `build_eq_filter`
/// fragments joined. `false` for a disabled state (even a
/// non-neutral one) and for an enabled-but-neutral state
/// (including values that sanitize to neutral), and `true` as
/// soon as the state emits an `eq=`/`gblur=` fragment. This is
/// the single-state counterpart for call sites holding the one
/// state the effects panel edits, where the slice form below (or
/// its inline `ffmpeg_filter_chain(...).is_some()` spelling, as
/// used by `export_grab_uses_effects` in `app.rs`) would need a
/// borrowed one-element slice.
pub fn effect_chain_is_active(state: &EffectState) -> bool {
    state.enabled && build_eq_filter(state).is_some()
}

/// Whether `states` contributes any segment to the filter chain
/// (T1943): exactly `ffmpeg_filter_chain(states).is_some()`, the
/// same predicate as [`has_visible_effects`] under the
/// chain-active name.
///
/// `false` for an empty slice, and for all-disabled /
/// all-neutral slices (including sanitize-to-neutral values);
/// `true` as soon as one state emits an `eq=`/`gblur=` fragment.
/// Alias-named for call sites that think in terms of whether the
/// export chain is active (e.g. choosing the plain preview/export
/// grab over the effects-aware one, whose argv is identical when
/// this is `false`); the two names always agree, as both are
/// defined as `ffmpeg_filter_chain(...).is_some()`.
pub fn effect_chain_is_active_for(states: &[EffectState]) -> bool {
    ffmpeg_filter_chain(states).is_some()
}

/// Combined deterministic preview-request key for simple callers:
/// FNV-1a 64 over `source`, a `0xFF` separator (never a valid UTF-8
/// byte), `time_sec_bits` in little-endian, another separator, and
/// the [`effects_fingerprint`] of `effects` in little-endian.
///
/// `time_sec_bits` is caller-owned canonical time bits (e.g.
/// `playhead_sec.to_bits()`); distinct bits give distinct keys even
/// within one frame. Empty/disabled/neutral `effects` fold to the
/// [`effects_fingerprint`] empty value, so they share a key with
/// no effects at the same source/time. Stable across calls and
/// runs like [`effects_fingerprint`].
///
/// Prefer folding [`effects_fingerprint`] into `preview.rs`'s
/// existing `RequestKey` tuple there (see the integrator note on
/// [`effects_fingerprint`]); this helper is for standalone
/// dedupe/cache keys keyed by a string source and exact time bits.
pub fn preview_request_key(source: &str, time_sec_bits: u64, effects: &[EffectState]) -> u64 {
    const SEPARATOR: u8 = 0xFF;
    let mut hash = FNV1A64_OFFSET_BASIS;
    hash = fnv1a64_update(hash, source.as_bytes());
    hash = fnv1a64_update(hash, &[SEPARATOR]);
    hash = fnv1a64_update(hash, &time_sec_bits.to_le_bytes());
    hash = fnv1a64_update(hash, &[SEPARATOR]);
    hash = fnv1a64_update(hash, &effects_fingerprint(effects).to_le_bytes());
    hash
}

/// Serialize `effects` as a pretty-printed standalone JSON array.
///
/// Each entry is an object with exactly the keys `brightness`,
/// `contrast`, `saturation`, `blur_px` (numbers, in the slider units
/// documented at the top of this module) and `enabled` (bool), e.g.
/// `[{"brightness": 25.0, "contrast": 0.0, "saturation": 0.0,
/// "blur_px": 0.0, "enabled": true}]` (key order in the output is
/// whatever `serde_json` emits and is not part of the format). An
/// empty slice serializes as `"[]"`. This is the standalone format
/// described in the module docs, NOT the `model::Clip.effects`
/// project-file wire format.
///
/// Each state is sanitized on a copy first (the slice is never
/// mutated), so out-of-range values are clamped and non-finite
/// values become neutral `0` instead of failing to serialize; a
/// round trip through [`effects_from_json`] therefore preserves
/// every in-range state exactly — including disabled and fully
/// neutral ones — and clamps the rest. Infallible by construction:
/// serialization of this plain `Value` tree cannot fail, and any
/// unexpected error degrades to `"[]"`.
pub fn effects_to_json(effects: &[EffectState]) -> String {
    let entries: Vec<serde_json::Value> = effects
        .iter()
        .map(|state| {
            let mut clean = state.clone();
            clean.sanitize();
            serde_json::json!({
                "brightness": f64::from(clean.brightness),
                "contrast": f64::from(clean.contrast),
                "saturation": f64::from(clean.saturation),
                "blur_px": f64::from(clean.blur_px),
                "enabled": clean.enabled,
            })
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::Value::Array(entries))
        .unwrap_or_else(|_| "[]".to_string())
}

/// Short name for a JSON value's type, for error messages.
fn json_type_name(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

/// Read the optional numeric field `field` of one entry: `Ok(None)`
/// when the key is absent, `Err` (naming `index` and `field`) when it
/// is present but not a JSON number.
fn effects_number_field(
    object: &serde_json::Map<String, serde_json::Value>,
    index: usize,
    field: &str,
) -> Result<Option<f32>, String> {
    match object.get(field) {
        None => Ok(None),
        Some(value) => value.as_f64().map(|n| Some(n as f32)).ok_or_else(|| {
            format!(
                "effects[{index}].{field}: expected a number, found {}",
                json_type_name(value)
            )
        }),
    }
}

/// Parse a standalone effects JSON array (see [`effects_to_json`] for
/// the format) back into effect states.
///
/// The top level must be a JSON array and each entry a JSON object;
/// anything else, malformed JSON, a non-number numeric field
/// (`brightness` / `contrast` / `saturation` / `blur_px`) or a
/// non-boolean `enabled` is an `Err` naming the offending entry
/// index (`effects[<i>]...`). Missing fields fall back to the
/// neutral defaults of [`EffectState::default`] (`0` for every
/// numeric field, `enabled: true`), unknown keys are ignored, and
/// every entry is [`EffectState::sanitize`]d before it is returned,
/// so out-of-range values are clamped into range (e.g. `999` ->
/// `100`, a negative `blur_px` -> `0`) while `enabled` is preserved.
pub fn effects_from_json(json: &str) -> Result<Vec<EffectState>, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid effects JSON: {e}"))?;
    let entries = value.as_array().ok_or_else(|| {
        format!(
            "invalid effects JSON: expected a top-level array of effect objects, found {}",
            json_type_name(&value)
        )
    })?;
    let mut effects = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let object = entry.as_object().ok_or_else(|| {
            format!(
                "effects[{index}]: expected an object, found {}",
                json_type_name(entry)
            )
        })?;
        let mut state = EffectState {
            brightness: effects_number_field(object, index, "brightness")?.unwrap_or(0.0),
            contrast: effects_number_field(object, index, "contrast")?.unwrap_or(0.0),
            saturation: effects_number_field(object, index, "saturation")?.unwrap_or(0.0),
            blur_px: effects_number_field(object, index, "blur_px")?.unwrap_or(0.0),
            ..EffectState::default()
        };
        if let Some(enabled) = object.get("enabled") {
            state.enabled = enabled.as_bool().ok_or_else(|| {
                format!(
                    "effects[{index}].enabled: expected a boolean, found {}",
                    json_type_name(enabled)
                )
            })?;
        }
        state.sanitize();
        effects.push(state);
    }
    Ok(effects)
}

/// Write `effects` to `path` as pretty standalone JSON (see
/// [`effects_to_json`]).
///
/// Thin wrapper: a direct `fs::write` of exactly the
/// [`effects_to_json`] output (creating/truncating the file). The
/// parent directory is NOT created — the caller owns ensuring it
/// exists, so a missing parent is an `Err`.
pub fn save_effects_to_path(path: &Path, effects: &[EffectState]) -> Result<(), String> {
    let json = effects_to_json(effects);
    std::fs::write(path, json).map_err(|e| {
        format!("failed to write effects to {}: {e}", path.display())
    })
}

/// Read effects previously written by [`save_effects_to_path`].
///
/// Thin wrapper: `fs::read_to_string` plus [`effects_from_json`], so
/// read/parse failures and entry errors (which name the entry index)
/// are `Err`s describing `path`. A missing file is an `Err`, not an
/// empty/default state.
pub fn load_effects_from_path(path: &Path) -> Result<Vec<EffectState>, String> {
    let json = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read effects from {}: {e}", path.display()))?;
    effects_from_json(&json)
        .map_err(|e| format!("invalid effects in {}: {e}", path.display()))
}

/// Read a numeric model param: the `f64` at `params[key]` when it is a
/// finite JSON number, else the engine-style neutral `fallback`
/// (mirroring the web engine's `readEffectNumber(raw, fallback)`:
/// missing and wrong-typed values resolve to the fallback instead of
/// failing).
fn model_param_number(effect: &crate::model::Effect, key: &str, fallback: f64) -> f64 {
    effect
        .params
        .get(key)
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite())
        .unwrap_or(fallback)
}

/// Convert one project-file effect (`model::Effect`, the
/// `Clip.effects` wire shape) into one [`EffectState`], if the kind is
/// known to this module (T1372; closes the "no such mapping" gap noted
/// at the top of this file).
///
/// `model::Effect` evidence (`model.rs`): `effect_type` is the open
/// TS `type` string (`#[serde(rename = "type")]`), `params` is a
/// `BTreeMap<String, Value>` (`Record<string, unknown>`, default
/// `{}`), and `enabled` is a bool defaulting to `true` when absent in
/// JSON. The known kind strings are exactly the lowercase web
/// `VideoEffectType` / inspector spellings (`"brightness"`,
/// `"contrast"`, `"saturation"`, `"grayscale"`, `"blur"`); matching is
/// exact (no trimming or case folding, no aliases), and every other
/// kind — `"sepia"`, `"invert"`, `"hue"`, `"hue-saturation"`,
/// `"vignette"`, `"grain"`/`"film-grain"`, `"sharpen"`, audio kinds
/// such as `"eq"`, empty or capitalised spellings — returns `None`.
/// Unknown kinds are never coerced into a near-equivalent known kind
/// (e.g. a `"hue-saturation"` effect is not partially read as a
/// saturation effect even though it carries a `saturation` param);
/// [`EffectState`] has no fields for them (see the module docs).
///
/// One deliberate exclusion (T2720 Option B): `"chromaKey"` also
/// returns `None` here even though it is a real web kind with
/// params this module could parse — chroma rendering is owned by
/// the export extractor's per-clip spec segment and the preview
/// pane's chroma field (see the module docs), and reading it
/// into [`EffectState`] would put a second, wrongly-placed key
/// into the global chain. The explicit match arm below pins that
/// instead of relying on the fallthrough.
///
/// Param keys and saved-project (runtime) units — the units the web
/// inspector writes into `Clip.effects` and the CPU/ffmpeg path reads
/// back (core `effect-parameter-units.ts`: saved projects use
/// percentage points for brightness; "never infer units from a
/// value's magnitude"). These are *saved* units, not the normalised
/// preset/AI boundary units that `color.rs` converts for
/// `FILTER_PRESETS` (there, a preset brightness `0.1` is an `eq`
/// value; a saved brightness param `0.1` is 0.1 percentage points):
///
/// | `effect_type` | param key (neutral) | conversion to [`EffectState`]            |
/// |---------------|---------------------|------------------------------------------|
/// | `"brightness"`| `value` (`0`)       | `brightness = value` (percentage points, `-100..=100` direct) |
/// | `"contrast"`  | `value` (`1`)       | `contrast = (value - 1) * 100` (multiplier to centred slider) |
/// | `"saturation"`| `value` (`1`)       | `saturation = (value - 1) * 100`         |
/// | `"blur"`      | `radius` (`0`)      | `blur_px = radius` (px, `0..=100`; reused 1:1 as the `gblur` sigma — see the module table; auxiliary params such as `type: "gaussian"` are ignored) |
/// | `"grayscale"` | `amount` (`1`)      | `saturation = -100 * amount.clamp(0, 1)` (the existing greyscale approximation: full grayscale is saturation `-100` -> `eq` `saturation=0`; there is no grayscale field or `hue=`/`grayscale` token) |
///
/// A missing or wrong-typed numeric param falls back to that kind's
/// neutral value above (the web engine's behaviour), so a known kind
/// always yields `Some` — including a fully neutral one (e.g.
/// `"brightness"` with `{}` params, or `"grayscale"` with
/// `amount: 0`). All other fields stay neutral, `enabled` is copied
/// verbatim from the model (`false` stays `false`, with its values
/// preserved), and the result is [`EffectState::sanitize`]d, so
/// out-of-range params clamp into the slider ranges (e.g. brightness
/// `999` -> `100`, contrast `3` -> `100`, blur radius `-5` -> `0`).
/// The model's `id`, `metadata` and `extra` have no [`EffectState`]
/// counterpart and are dropped here (see [`model_effects_from_state`]
/// for the empty-id consequence on the way back).
pub fn effect_state_from_model(effect: &crate::model::Effect) -> Option<EffectState> {
    let mut state = EffectState {
        enabled: effect.enabled,
        ..EffectState::default()
    };
    match effect.effect_type.as_str() {
        "brightness" => {
            state.brightness = model_param_number(effect, "value", 0.0) as f32;
        }
        "contrast" => {
            state.contrast = ((model_param_number(effect, "value", 1.0) - 1.0) * 100.0) as f32;
        }
        "saturation" => {
            state.saturation =
                ((model_param_number(effect, "value", 1.0) - 1.0) * 100.0) as f32;
        }
        "blur" => {
            state.blur_px = model_param_number(effect, "radius", 0.0) as f32;
        }
        "grayscale" => {
            // Clamped like the CSS/inspector `amount` domain 0..=1;
            // a missing/wrong-typed amount defaults to full (1),
            // matching the web engine's `readEffectNumber(amount, 1)`.
            let amount = model_param_number(effect, "amount", 1.0).clamp(0.0, 1.0);
            state.saturation = (-100.0 * amount) as f32;
        }
        // T2720 Option B (module docs): chroma key is deliberately
        // not seeded here — export's per-clip spec segment and
        // preview's pane field are its sole renderers, so the
        // global chain can never double-render a key.
        "chromaKey" => return None,
        _ => return None,
    }
    state.sanitize();
    Some(state)
}

/// Convert a slice of project-file effects into effect states, in
/// slice order, silently skipping kinds [`effect_state_from_model`]
/// does not know (unknown -> `None`, never coerced) — the direct
/// bridge for `Clip.effects` (and symmetrically, state slices that
/// contain an unknown-kind entry simply lose it here; the caller
/// owns deciding whether that loss matters before discarding the
/// originals). Disabled known-kind effects are preserved (as
/// disabled states), not filtered out.
pub fn effect_states_from_model(effects: &[crate::model::Effect]) -> Vec<EffectState> {
    effects.iter().filter_map(effect_state_from_model).collect()
}

/// Look up the seeded [`EffectState`] for one clip in a project file
/// (T1996).
///
/// Adaptation note: the existing bridges do **not** return a per-clip
/// map or `Vec<(String, EffectState)>` keyed by clip id --
/// [`effect_states_from_model`] takes a single clip's
/// `&[crate::model::Effect]` slice and returns one single-field
/// state per known-kind entry, in slice order. This wrapper supplies
/// the missing by-clip-id step: it trims `clip_id` (a blank or
/// whitespace-only id yields `None`, and never matches even a clip
/// whose stored id is blank), finds the first clip whose trimmed
/// `id` equals the trimmed `clip_id` (case-sensitive, like other id
/// lookups), delegates to [`effect_states_from_model`] on that
/// clip's `effects` only (`audio_effects` are ignored -- they are
/// not the visual adjustments this panel edits; chroma is likewise
/// unread -- T2720: a clip whose only key data is a `"chromaKey"`
/// effect and/or typed `clip.chroma_key` seeds `None` here, that
/// seeding/precedence being owned by `inspector.rs` green-screen
/// props and `export.rs` extractor synthesis), and folds the
/// resulting single-field states back into one combined state --
/// the inverse of the explosion [`model_effects_from_state`]
/// documents, so a clip saved as separate brightness / contrast /
/// saturation / blur entries seeds the panel whole instead of
/// showing only its first entry.
///
/// Search scope: `project.project.timeline.tracks[].clips[]` (the
/// main timeline), in track-then-clip order; the first match wins
/// if a hand-edited file duplicates an id. Sequences' own timelines
/// and the separate text/shape/svg/sticker clip collections are not
/// searched. `None` when no clip matches, when the clip's `effects`
/// are empty, or when every entry is an unknown kind (skipped by
/// the bridge, never coerced); a known-kind entry that converts to
/// a neutral state still yields `Some` (sanitized by the bridge).
/// Folding: fields are taken from the first state in slice order
/// whose value for that field is non-neutral (`0` leaves the field
/// for a later duplicate entry) -- well-formed files hold at most
/// one entry per kind, so this only matters for hand-edited
/// duplicates -- and `enabled` is copied from the first known-kind
/// state (well-formed exploded entries all share one `enabled`;
/// mixed files collapse to that first flag, lossily). Pure: the
/// project is never mutated.
///
/// App follow-up (seed-on-selection, not wired here -- this helper
/// has no app callers yet, like the bridges): on selection change
/// the app shell should seed its panel state with
/// `effect_state_for_clip(file, selected_clip_id).unwrap_or_default()`
/// (the `None` cases above seed the neutral, enabled default), and
/// on edit persist back through [`model_effects_from_state`],
/// reminting the empty effect ids it emits (see
/// `fresh_model_effect`) into the selected clip's `effects`.
pub fn effect_state_for_clip(
    project: &crate::model::ProjectFile,
    clip_id: &str,
) -> Option<EffectState> {
    let needle = clip_id.trim();
    if needle.is_empty() {
        return None;
    }
    let clip = project
        .project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| track.clips.iter())
        .find(|clip| clip.id.trim() == needle)?;
    let mut states = effect_states_from_model(&clip.effects).into_iter();
    let first = states.next()?;
    let mut combined = EffectState {
        enabled: first.enabled,
        ..EffectState::default()
    };
    for state in std::iter::once(first).chain(states) {
        // First non-neutral value per field wins: a `0.0` here is
        // "this single-field state did not set the field" (or set
        // it neutrally), so it never overwrites -- and a duplicate
        // entry later in the slice can still fill a field an
        // earlier neutral entry left at `0.0`.
        if combined.brightness == 0.0 {
            combined.brightness = state.brightness;
        }
        if combined.contrast == 0.0 {
            combined.contrast = state.contrast;
        }
        if combined.saturation == 0.0 {
            combined.saturation = state.saturation;
        }
        if combined.blur_px == 0.0 {
            combined.blur_px = state.blur_px;
        }
    }
    Some(combined)
}

/// Build one fresh `model::Effect` for [`model_effects_from_state`]:
/// a single primary param, `metadata: None`, empty `extra`, and —
/// deliberately — an **empty `id`**. `model::Effect.id` is a required
/// `String` with no serde default, and [`EffectState`] carries no id
/// to reuse, so there is nothing faithful to copy: a deterministic
/// minted id such as `"effect-{i}"` would collide when the output is
/// applied twice or to several clips, so instead the empty string is
/// the documented sentinel. An integrator must replace every empty
/// id with a fresh one at apply/persist time (e.g.
/// `crate::project_io::fresh_id("effect")`, `pub(crate)` in
/// `project_io.rs`) and must never write these effects to a project
/// file with the empty id still in place.
fn fresh_model_effect(
    effect_type: &str,
    param_key: &str,
    param_value: f64,
    enabled: bool,
) -> crate::model::Effect {
    let mut params = BTreeMap::new();
    params.insert(
        param_key.to_string(),
        serde_json::Value::from(param_value),
    );
    crate::model::Effect {
        id: String::new(),
        effect_type: effect_type.to_string(),
        params,
        enabled,
        metadata: None,
        extra: BTreeMap::new(),
    }
}

/// Convert effect states back into project-file effects (the inverse
/// of [`effect_state_from_model`], T1372).
///
/// [`EffectState`] packs up to four adjustments into one record the
/// model stores as separate per-kind entries, so each state explodes
/// into one model effect per *non-neutral* field, in the fixed order
/// brightness, contrast, saturation/grayscale, blur, using the same
/// saved-project units (see the table on [`effect_state_from_model`]):
/// brightness `value` is the slider value verbatim, contrast /
/// saturation `value` is `1 + slider / 100`, and blur `radius` is
/// `blur_px` verbatim. Each state is sanitized on a copy first (the
/// slice is never mutated), so out-of-range slider values persist
/// clamped. Every emitted effect carries the state's `enabled`
/// (disabled non-neutral states round-trip as disabled model
/// effects) and an empty `id` (see `fresh_model_effect`: the
/// integrator remints via `fresh_id` at apply time).
///
/// Two normalisations are inherent (no `EffectState` field records
/// the original kind/provenance):
///
/// - a saturation of exactly `-100` (full greyscale, e.g. the `Mono`
///   preset) emits a `"grayscale"` effect (`amount: 1`) instead of a
///   `"saturation"` effect (`value: 0`), because that is the kind
///   [`effect_state_from_model`] maps *to* saturation `-100`; the
///   two are `eq`-identical (`saturation=0`) but not kind-identical
///   in the written file. Partial greyscale (`amount: 0.5` ->
///   saturation `-50`) comes back as a plain saturation effect
///   (`value: 0.5`), likewise `eq`-equivalent after the first hop.
/// - a fully neutral state emits nothing (there is no non-neutral
///   field to name), so its `enabled` flag is not represented; this
///   matches [`ffmpeg_filter_chain`], where neutral states contribute
///   nothing either.
///
/// No `"chromaKey"` effect is ever emitted (T2720): the state
/// carries no chroma, so a stored chromaKey entry is dropped by
/// this conversion (and by the app's wholesale write-back once a
/// known field changes — the documented unrepresentable-kinds
/// loss); chroma persists only via the typed field / inspector
/// apply seam.
///
/// Round trip: model -> state -> model preserves kind and params for
/// every known kind at full strength (with the saturation `-100` <->
/// grayscale `amount: 1` normalisation above). In the other
/// direction a combined state comes back from
/// [`effect_states_from_model`] as one single-field state per emitted
/// effect (field-for-field equal in aggregate, not as the original
/// combined record), with the same saturation/grayscale naming choice
/// and the drop of neutral states.
pub fn model_effects_from_state(states: &[EffectState]) -> Vec<crate::model::Effect> {
    let mut effects = Vec::new();
    for state in states {
        let mut clean = state.clone();
        clean.sanitize();
        if clean.brightness != 0.0 {
            effects.push(fresh_model_effect(
                "brightness",
                "value",
                f64::from(clean.brightness),
                clean.enabled,
            ));
        }
        if clean.contrast != 0.0 {
            effects.push(fresh_model_effect(
                "contrast",
                "value",
                1.0 + f64::from(clean.contrast) / 100.0,
                clean.enabled,
            ));
        }
        if clean.saturation == -100.0 {
            effects.push(fresh_model_effect(
                "grayscale",
                "amount",
                1.0,
                clean.enabled,
            ));
        } else if clean.saturation != 0.0 {
            effects.push(fresh_model_effect(
                "saturation",
                "value",
                1.0 + f64::from(clean.saturation) / 100.0,
                clean.enabled,
            ));
        }
        if clean.blur_px != 0.0 {
            effects.push(fresh_model_effect(
                "blur",
                "radius",
                f64::from(clean.blur_px),
                clean.enabled,
            ));
        }
    }
    effects
}

// --- User preset persistence (T1742, migration 3.6.1 presets gap) -------

/// File name of the persisted user-presets JSON inside the config
/// directory (see [`user_presets_path`]).
pub const USER_PRESETS_FILE_NAME: &str = "effects-presets.json";

/// One user-saved effect preset: an owned name plus the
/// [`EffectState`] to apply (the persisted counterpart of a built-in
/// [`EffectPreset`]).
///
/// This is a separate type from [`EffectPreset`] because the
/// built-in's `&'static str` name/description cannot hold a name
/// loaded from disk (see the module docs); [`EffectState`] likewise
/// has no serde derive to reuse, so the JSON handling below builds
/// and parses `serde_json::Value` objects, delegating the nested
/// state to [`effects_from_json`]’s standalone format.
#[derive(Clone, Debug, PartialEq)]
pub struct UserEffectPreset {
    /// Display / lookup name, e.g. `"My Look"`. Stored verbatim;
    /// matching (see [`upsert_user_preset`] / [`remove_user_preset`])
    /// trims surrounding whitespace and ignores ASCII case, like
    /// [`preset_by_name`]. A name that is empty after trimming is
    /// rejected by [`save_user_presets`] / [`load_user_presets`].
    pub name: String,
    /// The adjustments to copy into a state on apply (through
    /// [`apply_preset`]-style overwrite semantics at the call site,
    /// or by cloning the state directly).
    pub state: EffectState,
}

impl UserEffectPreset {
    /// Build a user preset from a name and a state.
    ///
    /// Both are stored verbatim (no trimming or sanitizing):
    /// [`save_user_presets`] persists a sanitized copy of the state
    /// and rejects blank names, and [`load_user_presets`] sanitizes
    /// every loaded state.
    pub fn new(name: impl Into<String>, state: EffectState) -> Self {
        Self {
            name: name.into(),
            state,
        }
    }
}

/// `std::env` value `name` as a path, treating unset, empty, and
/// whitespace-only values as absent; non-UTF-8 values are kept as-is
/// (mirrors the `env_path` helper in `fonts.rs`).
fn user_presets_env_path(name: &str) -> Option<PathBuf> {
    let value = std::env::var_os(name)?;
    let path = PathBuf::from(value);
    if path.as_os_str().is_empty() {
        return None;
    }
    if let Some(text) = path.to_str() {
        if text.trim().is_empty() {
            return None;
        }
    }
    Some(path)
}

/// Home directory from the environment only: `USERPROFILE` then
/// `HOME` on Windows, `HOME` then `USERPROFILE` elsewhere; `None`
/// when neither is set and non-blank (mirrors `fonts.rs::home_dir`).
fn user_presets_home_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        user_presets_env_path("USERPROFILE").or_else(|| user_presets_env_path("HOME"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        user_presets_env_path("HOME").or_else(|| user_presets_env_path("USERPROFILE"))
    }
}

/// Default location of the persisted user presets:
/// `effects-presets.json` inside the per-user config directory —
///
/// - `$APPDATA/openeditor/` when `APPDATA` is set and non-blank,
/// - else `$XDG_CONFIG_HOME/openeditor/` when `XDG_CONFIG_HOME` is
///   set and non-blank,
/// - else `<home>/.config/openeditor/` (`HOME`, with `USERPROFILE`
///   as the fallback on Windows and vice versa elsewhere — see
///   `user_presets_home_dir`),
/// - else the relative path `.config/openeditor/`.
///
/// Resolved with `std::env` only (no platform/user crates), mirroring
/// the `fonts.rs::user_fonts_dir` convention and the precedence of
/// `settings.rs::config_dir` (`APPDATA` before `XDG_CONFIG_HOME`
/// before `<home>/.config`; note this uses the lowercase
/// `openeditor` directory name as specified for this file, unlike
/// settings’ `OpenEditor`). The result is never empty. The directory
/// is not created here — [`save_user_presets`] creates it.
pub fn user_presets_path() -> PathBuf {
    user_presets_path_with(
        user_presets_env_path("APPDATA").as_deref(),
        user_presets_env_path("XDG_CONFIG_HOME").as_deref(),
        user_presets_home_dir().as_deref(),
    )
}

/// Pure core of [`user_presets_path`] over already-read environment
/// values, so every precedence shape is testable without mutating
/// process environment (mirroring `fonts.rs::user_fonts_dir_with`).
fn user_presets_path_with(
    appdata: Option<&Path>,
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
) -> PathBuf {
    if let Some(dir) = appdata {
        return dir.join("openeditor").join(USER_PRESETS_FILE_NAME);
    }
    if let Some(dir) = xdg_config_home {
        return dir.join("openeditor").join(USER_PRESETS_FILE_NAME);
    }
    if let Some(home) = home {
        return home
            .join(".config")
            .join("openeditor")
            .join(USER_PRESETS_FILE_NAME);
    }
    PathBuf::from(".config")
        .join("openeditor")
        .join(USER_PRESETS_FILE_NAME)
}

/// Save `presets` to `path` as a pretty-printed JSON array of
/// `{"name": ..., "state": {...}}` objects, where each nested
/// `state` uses exactly the standalone [`effects_to_json`] keys
/// (`brightness` / `contrast` / `saturation` / `blur_px` numbers in
/// slider units, `enabled` bool). An empty slice serializes as
/// `"[]"`.
///
/// Parent directories are created when missing (unlike
/// [`save_effects_to_path`], whose caller owns the parent), and the
/// write is atomic: the JSON goes to a sibling `.json.tmp` file
/// (`path.with_extension("json.tmp")`) that is then renamed over
/// the destination, with the settings.rs `Settings::save_to_path`
/// Windows retry — on a failed rename the destination is removed
/// (best-effort) and the rename retried once, and if that also
/// fails the temp file is removed and the first error returned —
/// so an interrupted save cannot leave a half-written file at
/// `path` (`settings.rs`, `save_to_path`).
///
/// Each state is sanitized on a copy first (the slice is never
/// mutated), so a round trip through [`load_user_presets`]
/// preserves every in-range preset exactly (names stored verbatim)
/// and clamps the rest. A preset whose name is empty after trimming
/// is an `Err` naming its index and `path` (nothing is written),
/// which keeps every successfully saved file loadable. IO and
/// serialization failures are `Err`s describing `path`.
pub fn save_user_presets(path: &Path, presets: &[UserEffectPreset]) -> Result<(), String> {
    for (index, preset) in presets.iter().enumerate() {
        if preset.name.trim().is_empty() {
            return Err(format!(
                "invalid user preset in {}: presets[{index}].name: \
                 preset name must not be empty",
                path.display()
            ));
        }
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "failed to create directory for user presets at {}: {e}",
                    path.display()
                )
            })?;
        }
    }
    let entries: Vec<serde_json::Value> = presets
        .iter()
        .map(|preset| {
            let mut clean = preset.state.clone();
            clean.sanitize();
            serde_json::json!({
                "name": preset.name,
                "state": {
                    "brightness": f64::from(clean.brightness),
                    "contrast": f64::from(clean.contrast),
                    "saturation": f64::from(clean.saturation),
                    "blur_px": f64::from(clean.blur_px),
                    "enabled": clean.enabled,
                },
            })
        })
        .collect();
    let json = serde_json::to_string_pretty(&serde_json::Value::Array(entries))
        .map_err(|e| format!("failed to serialize user presets for {}: {e}", path.display()))?;
    // Atomic sibling-temp rename, mirroring
    // `settings.rs::Settings::save_to_path`: write a `.json.tmp`
    // sibling, rename it over the destination, and on a failed
    // rename (Windows refuses to replace an existing file) remove
    // the destination best-effort and retry once.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| {
        format!(
            "failed to write user presets to {}: {e}",
            tmp.display()
        )
    })?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first_error) => {
            let _ = std::fs::remove_file(path);
            match std::fs::rename(&tmp, path) {
                Ok(()) => Ok(()),
                Err(_) => {
                    let _ = std::fs::remove_file(&tmp);
                    Err(format!(
                        "failed to save user presets to {}: {first_error}",
                        path.display()
                    ))
                }
            }
        }
    }
}

/// Parse the user-presets JSON written by [`save_user_presets`].
///
/// The top level must be a JSON array of objects, each carrying a
/// string `name` (non-empty after trimming) and a `state` object in
/// the standalone [`effects_from_json`] format; unknown keys are
/// ignored. Errors name the offending preset index
/// (`presets[<i>].name` / `presets[<i>].state.…`). Every state is
/// sanitized (via [`effects_from_json`]) before being returned.
/// Duplicate names (only possible in a hand-edited file, since
/// [`upsert_user_preset`] keeps at most one entry per name) are
/// preserved as stored.
fn user_presets_from_json(json: &str) -> Result<Vec<UserEffectPreset>, String> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| format!("invalid user presets JSON: {e}"))?;
    let entries = value.as_array().ok_or_else(|| {
        format!(
            "invalid user presets JSON: expected a top-level array of \
             preset objects, found {}",
            json_type_name(&value)
        )
    })?;
    let mut presets = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let object = entry.as_object().ok_or_else(|| {
            format!(
                "presets[{index}]: expected an object, found {}",
                json_type_name(entry)
            )
        })?;
        let name_value = object
            .get("name")
            .ok_or_else(|| format!("presets[{index}].name: missing preset name"))?;
        let name = name_value.as_str().ok_or_else(|| {
            format!(
                "presets[{index}].name: expected a string, found {}",
                json_type_name(name_value)
            )
        })?;
        if name.trim().is_empty() {
            return Err(format!(
                "presets[{index}].name: preset name must not be empty"
            ));
        }
        let state_value = object
            .get("state")
            .ok_or_else(|| format!("presets[{index}].state: missing preset state"))?;
        // Reuse the standalone states parser (its sanitizing and
        // per-field type checks included) on a one-element array,
        // remapping its `effects[0]` index prefix to this preset's
        // `presets[<i>].state`.
        let state_json = serde_json::to_string(state_value)
            .map_err(|e| format!("presets[{index}].state: {e}"))?;
        let states = effects_from_json(&format!("[{state_json}]")).map_err(|e| {
            e.replace("effects[0]", &format!("presets[{index}].state"))
        })?;
        let state = states.into_iter().next().ok_or_else(|| {
            format!("presets[{index}].state: missing preset state")
        })?;
        presets.push(UserEffectPreset {
            name: name.to_string(),
            state,
        });
    }
    Ok(presets)
}

/// Read user presets previously written by [`save_user_presets`].
///
/// A missing file (including a missing parent directory) is
/// `Ok(vec![])` — the first-run case, with no presets saved yet.
/// Any other read failure, malformed JSON, a non-array top level,
/// or a malformed entry (missing/non-string/blank `name`, missing
/// or wrongly-typed `state` fields — see `user_presets_from_json`)
/// is an `Err` naming `path` (entry errors also name the preset
/// index). Unlike [`load_effects_from_path`], a missing file is
/// therefore not an error here.
pub fn load_user_presets(path: &Path) -> Result<Vec<UserEffectPreset>, String> {
    let json = match std::fs::read_to_string(path) {
        Ok(json) => json,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(format!(
                "failed to read user presets from {}: {e}",
                path.display()
            ))
        }
    };
    user_presets_from_json(&json)
        .map_err(|e| format!("invalid user presets in {}: {e}", path.display()))
}

/// Insert `preset` into `presets`, replacing the existing entry with
/// the same name in place (position preserved; the new entry —
/// including its name spelling — wins wholesale).
///
/// Name matching trims surrounding whitespace and ignores ASCII
/// case on both sides, mirroring [`preset_by_name`], so upserting
/// `"vivid"` over a stored `"Vivid"` (or `"  Vivid  "`) replaces it
/// instead of appending a near-duplicate. Only the first matching
/// entry is replaced (a hand-edited file loaded via
/// [`load_user_presets`] could contain duplicates; files written
/// through this function contain at most one entry per name). A
/// preset whose name is empty after trimming is not stored at all
/// (blank names are rejected by [`save_user_presets`], so storing
/// one could never persist). Pure Vec operation; the caller owns
/// saving with [`save_user_presets`] afterwards if it wants the
/// change persisted.
pub fn upsert_user_preset(presets: &mut Vec<UserEffectPreset>, preset: UserEffectPreset) {
    let needle = preset.name.trim().to_string();
    if needle.is_empty() {
        return;
    }
    if let Some(existing) = presets
        .iter_mut()
        .find(|existing| existing.name.trim().eq_ignore_ascii_case(&needle))
    {
        *existing = preset;
    } else {
        presets.push(preset);
    }
}

/// Remove the first preset named `name` from `presets`, returning
/// `true` if one was removed and `false` if none matched (the slice
/// is then unchanged).
///
/// Matching trims surrounding whitespace and ignores ASCII case,
/// mirroring [`preset_by_name`]; an empty/whitespace-only `name`
/// never matches. Pure Vec operation; the caller owns saving with
/// [`save_user_presets`] afterwards if it wants the removal
/// persisted.
pub fn remove_user_preset(presets: &mut Vec<UserEffectPreset>, name: &str) -> bool {
    let needle = name.trim();
    if needle.is_empty() {
        return false;
    }
    if let Some(index) = presets
        .iter()
        .position(|preset| preset.name.trim().eq_ignore_ascii_case(needle))
    {
        presets.remove(index);
        true
    } else {
        false
    }
}

/// Remove every user preset from `presets`, returning how many
/// were removed (T1959).
///
/// Equivalent to recording `presets.len()`, calling
/// `presets.clear()`, and returning that count: a second call on
/// the now-empty Vec returns `0`. Only the owned user-preset Vec
/// is touched — the built-in [`EFFECT_PRESETS`] static table is
/// untouched (built-ins are a separate collection; they are never
/// merged into, shadowed by, or cleared alongside user presets).
/// Pure Vec operation; the caller owns saving with
/// [`save_user_presets`] afterwards if it wants the cleared state
/// persisted.
pub fn clear_user_presets(presets: &mut Vec<UserEffectPreset>) -> usize {
    let n = presets.len();
    presets.clear();
    n
}

/// Number of user presets in `presets` (T1959): exactly
/// `presets.len()`.
///
/// This counts only the owned user-preset slice, not the built-in
/// [`EFFECT_PRESETS`] table (see [`preset_names`] for the built-in
/// count). Pure: the slice is never mutated.
pub fn user_preset_count(presets: &[UserEffectPreset]) -> usize {
    presets.len()
}

/// Trimmed, de-duplicated names of `presets`, sorted for display
/// (T1896).
///
/// This is the user-preset counterpart of [`preset_names`], which only
/// lists the built-in [`EFFECT_PRESETS`] names (in panel order,
/// unsorted); it does not merge or shadow built-ins.
///
/// Each stored `name` is trimmed and blank/whitespace-only names are
/// skipped. Names are de-duplicated case-insensitively (ASCII, like
/// [`preset_by_name`] / [`remove_user_preset`]): the first spelling
/// encountered in slice order wins — including its trimmed form —
/// and later near-duplicates are dropped, so a hand-edited slice
/// holding both `"Beta"` and `"BETA"` yields only `"Beta"`. The
/// surviving names are then sorted with
/// `sort_by_key(|name| name.to_lowercase())`, i.e. by their lowercase
/// key rather than their raw spelling, so `"alpha"` sorts before
/// `"Beta"`. An empty slice — or one whose names are all blank —
/// returns an empty `Vec`. Pure: the slice is never mutated.
pub fn user_preset_names_sorted(presets: &[UserEffectPreset]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for preset in presets {
        let trimmed = preset.name.trim();
        if trimmed.is_empty() {
            continue;
        }
        if names
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            continue;
        }
        names.push(trimmed.to_string());
    }
    names.sort_by_key(|name| name.to_lowercase());
    names
}

/// Index of the first user preset called `name`, if any (T1896).
///
/// The user-preset counterpart of [`preset_by_name`] (which looks up
/// built-ins in [`EFFECT_PRESETS`]): matching trims surrounding
/// whitespace and ignores ASCII case on both sides, so `"beta"`,
/// `"BETA"` and `"  Beta  "` all find a preset stored as `"Beta"`
/// (or `"  Beta  "`), mirroring [`remove_user_preset`]. An
/// empty/whitespace-only `name` never matches — even if a stored
/// preset's name is blank — and unknown names return `None`. Only
/// the first matching index is returned (a hand-edited file loaded
/// via [`load_user_presets`] could contain duplicates). The returned
/// index can be used to index/mutate/remove the entry, like the
/// indices [`search_effect_presets`] returns. Pure: the slice is
/// never mutated.
pub fn user_preset_by_name(presets: &[UserEffectPreset], name: &str) -> Option<usize> {
    let needle = name.trim();
    if needle.is_empty() {
        return None;
    }
    presets
        .iter()
        .position(|preset| preset.name.trim().eq_ignore_ascii_case(needle))
}

/// Indices (in slice order) of the user presets whose `name`
/// contains `query`, matched like [`filter_effect_presets`]:
/// trimmed, case-insensitive substring (T1781, AUDIT-EFFECTS-36
/// §3.6.1).
///
/// A blank/whitespace-only query returns every index
/// (`0..presets.len()`); a query with no match — and any query on
/// an empty slice — returns an empty `Vec`. Indices (rather than
/// references) are returned so a caller holding a
/// `Vec<UserEffectPreset>` can index/mutate/remove the hits
/// without borrow friction. [`UserEffectPreset`] carries only a
/// `name` and a numeric [`EffectState`] — there is no
/// `description` or `category` field to search — so matching is
/// over the name only; states are not stringified or searched.
/// Pure: the slice is never mutated. Panel wiring note as on
/// [`filter_effect_presets`]: the caller owns the query text, and
/// [`render_effects_panel`] has no query storage of its own.
pub fn search_effect_presets(presets: &[UserEffectPreset], query: &str) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return (0..presets.len()).collect();
    }
    presets
        .iter()
        .enumerate()
        .filter(|(_, preset)| preset.name.to_lowercase().contains(&needle))
        .map(|(index, _)| index)
        .collect()
}

// --- Clip entry animation builders (T1667, migration 3.6.2 partial) -----

/// One clip entry-animation kind in the partial T1667 subset.
///
/// The variant names mirror the web canonical preset strings in
/// `CLIP_ANIMATION_PRESETS`
/// (`apps/web/src/services/clip-entry-exit-animation.ts`): `fade`,
/// `slide-left`, `slide-right`, `zoom-in`, `zoom-out` (see
/// [`Self::as_str`] / [`Self::from_web_name`]). The remaining web
/// presets (`none`, `slide-up`, `slide-down`, `rotate`, `blur`,
/// `iris-circle`/`iris-rectangle`/`iris-diamond`/`iris-star`) are
/// deliberately not in this subset: they map to no variant here
/// and [`Self::from_web_name`] returns `None` for them, never a
/// coerced near-equivalent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClipAnimationKind {
    /// Web `"fade"`: opacity `0 -> base` over the duration (entry).
    Fade,
    /// Web `"slide-left"`: enters from one frame-width left of its
    /// final position (web entry starts at `position.x - offsets.left`).
    SlideLeft,
    /// Web `"slide-right"`: enters from one frame-width right of its
    /// final position (web entry starts at `position.x + offsets.right`).
    SlideRight,
    /// Web `"zoom-in"`: scale `0.3 -> 1` of base, with opacity `0 -> base`.
    ZoomIn,
    /// Web `"zoom-out"`: scale `1.8 -> 1` of base, with opacity `0 -> base`.
    ZoomOut,
}

impl ClipAnimationKind {
    /// The canonical web preset string for this kind
    /// (`"fade"`, `"slide-left"`, `"slide-right"`, `"zoom-in"`,
    /// `"zoom-out"`).
    pub fn as_str(&self) -> &'static str {
        match self {
            ClipAnimationKind::Fade => "fade",
            ClipAnimationKind::SlideLeft => "slide-left",
            ClipAnimationKind::SlideRight => "slide-right",
            ClipAnimationKind::ZoomIn => "zoom-in",
            ClipAnimationKind::ZoomOut => "zoom-out",
        }
    }

    /// The kind named by a web preset string, if it is in this
    /// partial subset. Matching is exact (no trimming or case
    /// folding, no aliases), mirroring the model-effect mapping
    /// above: every other web preset (`"none"`, `"slide-up"`,
    /// `"rotate"`, `"blur"`, `"iris-*"`…) and any unknown spelling
    /// returns `None`.
    pub fn from_web_name(name: &str) -> Option<Self> {
        match name {
            "fade" => Some(ClipAnimationKind::Fade),
            "slide-left" => Some(ClipAnimationKind::SlideLeft),
            "slide-right" => Some(ClipAnimationKind::SlideRight),
            "zoom-in" => Some(ClipAnimationKind::ZoomIn),
            "zoom-out" => Some(ClipAnimationKind::ZoomOut),
            _ => None,
        }
    }
}

/// Easing curve for a [`ClipAnimation`], applied to raw linear
/// progress by [`animation_progress`].
///
/// Cubic polynomial easings (not CSS cubic-beziers): `EaseIn` is
/// `t³`, `EaseOut` is `1 - (1 - t)³`, `EaseInOut` is the cubic
/// `4t³` / `1 - (-2t + 2)³ / 2` split at `t = 0.5`. The web names
/// (`"linear"`, `"ease-in"`, `"ease-out"`, `"ease-in-out"` — the
/// `EasingType` strings used by the web entry/exit service, e.g.
/// entry default `"ease-out"`, exit default `"ease-in"`) are
/// mirrored by [`Self::as_str`] / [`Self::from_web_name`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnimationEase {
    /// `t`.
    Linear,
    /// `t³` (slow start).
    EaseIn,
    /// `1 - (1 - t)³` (slow end).
    EaseOut,
    /// Cubic ease-in-out split at `t = 0.5`.
    EaseInOut,
}

impl AnimationEase {
    /// The canonical web easing string for this curve.
    pub fn as_str(&self) -> &'static str {
        match self {
            AnimationEase::Linear => "linear",
            AnimationEase::EaseIn => "ease-in",
            AnimationEase::EaseOut => "ease-out",
            AnimationEase::EaseInOut => "ease-in-out",
        }
    }

    /// The curve named by a web easing string, if supported.
    /// Matching is exact; unsupported web spellings (e.g. `"ease"`,
    /// `"hold"`, camelCase legacy names) return `None`.
    pub fn from_web_name(name: &str) -> Option<Self> {
        match name {
            "linear" => Some(AnimationEase::Linear),
            "ease-in" => Some(AnimationEase::EaseIn),
            "ease-out" => Some(AnimationEase::EaseOut),
            "ease-in-out" => Some(AnimationEase::EaseInOut),
            _ => None,
        }
    }
}

/// Apply `ease` to raw progress `t` (clamped to `0..=1` first).
fn apply_animation_ease(ease: AnimationEase, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let eased = match ease {
        AnimationEase::Linear => t,
        AnimationEase::EaseIn => t * t * t,
        AnimationEase::EaseOut => {
            let u = 1.0 - t;
            1.0 - u * u * u
        }
        AnimationEase::EaseInOut => {
            if t < 0.5 {
                4.0 * t * t * t
            } else {
                let u = -2.0 * t + 2.0;
                1.0 - (u * u * u) / 2.0
            }
        }
    };
    eased.clamp(0.0, 1.0)
}

/// One entry animation: a [`ClipAnimationKind`], its duration in
/// seconds, and its [`AnimationEase`].
///
/// Mirrors the web entry-service `TransitionConfig {preset,
/// duration, easing}` shape for the five-kind subset (see
/// [`ClipAnimationKind`]). `duration_sec` is stored verbatim;
/// degenerate values are handled at use time, not rejected here:
/// [`animation_progress`] treats a non-positive or non-finite
/// duration as instantly complete for `local_time_sec >= 0`, and
/// [`animation_filter_chain`] emits no segment for one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipAnimation {
    /// Which entry animation plays.
    pub kind: ClipAnimationKind,
    /// Animation duration in seconds (entry-local timeline).
    pub duration_sec: f64,
    /// Easing applied to linear progress.
    pub ease: AnimationEase,
}

impl ClipAnimation {
    /// Build an animation from its kind, duration (seconds) and ease.
    pub fn new(kind: ClipAnimationKind, duration_sec: f64, ease: AnimationEase) -> Self {
        Self {
            kind,
            duration_sec,
            ease,
        }
    }
}

/// Eased entry-animation progress at entry-local time
/// `local_time_sec`, clamped to `0..=1`.
///
/// Raw progress is `local_time_sec / duration_sec` clamped to
/// `0..=1`, then [`AnimationEase`] is applied (via the private
/// `apply_animation_ease` helper). Edge cases, all clamped rather
/// than failing:
///
/// - `local_time_sec < 0` (including `-inf`) -> `0`;
///   `local_time_sec > duration_sec` (including `+inf`) -> `1`;
///   `NaN` time -> `0`.
/// - a non-positive or non-finite `duration_sec` completes
///   instantly: `1` for any `local_time_sec >= 0`, else `0`.
pub fn animation_progress(anim: &ClipAnimation, local_time_sec: f64) -> f32 {
    if local_time_sec.is_nan() {
        return 0.0;
    }
    let raw: f32 = if !anim.duration_sec.is_finite() || anim.duration_sec <= 0.0 {
        if local_time_sec >= 0.0 {
            1.0
        } else {
            0.0
        }
    } else {
        (local_time_sec / anim.duration_sec).clamp(0.0, 1.0) as f32
    };
    apply_animation_ease(anim.ease, raw)
}

/// The visual state of one [`ClipAnimation`] at an entry-local time.
///
/// `alpha` is an opacity multiplier (`0..=1` in practice for the
/// entry kinds; the caller multiplies it by the clip's own base
/// opacity), `scale` is a multiplier on the clip's base scale
/// (`1.0` = natural size), and `offset_x_px` / `offset_y_px` are
/// displacements from the clip's final position expressed in
/// *frame-fraction units* despite the `_px` suffix (kept per the
/// T1667 field spec): `-1.0`/`1.0` is one full frame width/height
/// of displacement, so multiply by the frame width/height in px
/// to get a pixel offset. Sign follows canvas convention: negative
/// `offset_x_px` is displaced left of the final position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationSample {
    /// Opacity multiplier for this instant.
    pub alpha: f32,
    /// X displacement from the final position, in frame fractions
    /// (multiply by frame width px for pixels); see the type docs.
    pub offset_x_px: f32,
    /// Y displacement from the final position, in frame fractions
    /// (multiply by frame height px for pixels); see the type docs.
    pub offset_y_px: f32,
    /// Scale multiplier on the clip's base scale (`1.0` natural).
    pub scale: f32,
}

/// Sample `anim` at entry-local `local_time_sec` (entry semantics,
/// mirroring the web `generateKeyframes` entry keyframes), with
/// `p = animation_progress(anim, local_time_sec)`:
///
/// | kind | `alpha` | `offset_x_px` | `offset_y_px` | `scale` |
/// |------|---------|--------------|--------------|---------|
/// | `Fade` | `p` | `0` | `0` | `1` |
/// | `SlideLeft` | `1` | `-(1 - p)` | `0` | `1` |
/// | `SlideRight` | `1` | `1 - p` | `0` | `1` |
/// | `ZoomIn` | `p` | `0` | `0` | `0.3 + 0.7p` |
/// | `ZoomOut` | `p` | `0` | `0` | `1.8 - 0.8p` |
///
/// The zoom scale endpoints (`0.3` / `1.8`, offsets are one full
/// frame fraction) are the web entry keyframe constants. At
/// `local_time_sec >= duration_sec` every kind settles on its
/// final position (`alpha` `1`, offsets `0`, `scale` `1`); at
/// `0` each kind is at its entry
/// start. Pure math: no ffmpeg or egui involvement, so slide/zoom
/// sampling works even though [`animation_filter_chain`] does not
/// emit ffmpeg for those kinds yet.
pub fn sample_animation(anim: &ClipAnimation, local_time_sec: f64) -> AnimationSample {
    let p = animation_progress(anim, local_time_sec);
    match anim.kind {
        ClipAnimationKind::Fade => AnimationSample {
            alpha: p,
            offset_x_px: 0.0,
            offset_y_px: 0.0,
            scale: 1.0,
        },
        ClipAnimationKind::SlideLeft => AnimationSample {
            alpha: 1.0,
            offset_x_px: -(1.0 - p),
            offset_y_px: 0.0,
            scale: 1.0,
        },
        ClipAnimationKind::SlideRight => AnimationSample {
            alpha: 1.0,
            offset_x_px: 1.0 - p,
            offset_y_px: 0.0,
            scale: 1.0,
        },
        ClipAnimationKind::ZoomIn => AnimationSample {
            alpha: p,
            offset_x_px: 0.0,
            offset_y_px: 0.0,
            scale: 0.3 + 0.7 * p,
        },
        ClipAnimationKind::ZoomOut => AnimationSample {
            alpha: p,
            offset_x_px: 0.0,
            offset_y_px: 0.0,
            scale: 1.8 - 0.8 * p,
        },
    }
}

/// Build the ffmpeg `-vf` fragment for one entry animation at
/// frame size `width` x `height`.
///
/// Honest subset (T1667 partial): only `Fade` is supported,
/// emitting the entry fade-in segment
/// `fade=t=in:st=0:d=<duration_sec>` (numbers via the file's
/// `format_ffmpeg_number` helper; `st=0` is entry-local, so on a
/// whole-timeline chain the integrator must offset `st=` by the
/// clip's start). `Fade` with a non-positive or non-finite
/// duration emits nothing (`None` — a zero-length fade is a
/// no-op). Every other kind returns `None`: a faithful slide
/// needs per-clip overlay/crop expressions and a faithful zoom
/// needs scale/crop (or zoompan) driven by entry-local time,
/// neither of which this builder fabricates — sampling those
/// kinds is available purely via [`sample_animation`]. An exit
/// fade (`fade=t=out`) is likewise not emitted: [`ClipAnimation`]
/// carries no clip duration or entry/exit side, so its start
/// time cannot be computed from this struct alone.
///
/// `width`/`height` are part of the builder signature for parity
/// with the future slide/zoom ffmpeg forms; the fade filter is
/// resolution-independent, so they do not affect the output today.
pub fn animation_filter_chain(
    anim: &ClipAnimation,
    _width: u32,
    _height: u32,
) -> Option<String> {
    match anim.kind {
        ClipAnimationKind::Fade => {
            if !anim.duration_sec.is_finite() || anim.duration_sec <= 0.0 {
                return None;
            }
            Some(format!(
                "fade=t=in:st=0:d={}",
                format_ffmpeg_number(anim.duration_sec as f32)
            ))
        }
        _ => None,
    }
}

/// Render the effects controls into an existing `ui`: an enable
/// checkbox, a preset picker row (one `selectable_label` per entry of
/// [`EFFECT_PRESETS`], applying it on click via [`apply_preset`]; the
/// currently matching preset is highlighted and each label carries the
/// preset's description as hover text), one slider per adjustment
/// (with its value shown), a small muted [`chain_preview_text_for_state`]
/// label under the sliders showing the export `-vf` fragment the current
/// state produces (or the passthrough text when it produces none), and
/// a Reset button restoring the defaults.
/// Sliders are greyed out while disabled, but the preset row stays
/// clickable (applying a preset re-enables the state). Mutates `state`
/// in place (state only, no side effects); values are sanitized before
/// and after the widgets run. Returns `()` deliberately (T2155): the
/// app shell snapshot-compares its `EffectState` around this call —
/// and around the color window sharing the same state — to detect
/// edits for per-clip write-back back through
/// [`model_effects_from_state`] (see `write_back_effects_if_changed`
/// in `app.rs`), so no `bool`-changed signature is needed here.
/// There is deliberately no chroma-key subsection (T2720 Option B,
/// see the module docs): the inspector green-screen section owns
/// that editing surface, and a second editor here would need its
/// own seed/write-back lane against the single-renderer rule.
pub fn render_effects_panel(ui: &mut Ui, state: &mut EffectState) {
    state.sanitize();

    ui.heading("Effects");
    ui.separator();
    ui.checkbox(&mut state.enabled, "Enabled");
    ui.add_space(4.0);

    ui.label("Presets");
    // The currently applied preset (for highlighting), resolved
    // before the row so no borrow of `state` is held across it; the
    // click is likewise deferred until after the row (the same
    // pattern as `color::render_color_panel`).
    let active_name: Option<&'static str> = EFFECT_PRESETS
        .iter()
        .find(|preset| state.enabled && *state == preset.state)
        .map(|preset| preset.name);
    let mut clicked: Option<&'static EffectPreset> = None;
    ui.horizontal_wrapped(|ui| {
        for preset in EFFECT_PRESETS {
            if ui
                .selectable_label(active_name == Some(preset.name), preset.name)
                .on_hover_text(preset.description)
                .clicked()
                && clicked.is_none()
            {
                clicked = Some(preset);
            }
        }
    });
    if let Some(preset) = clicked {
        apply_preset(state, preset);
    }
    ui.add_space(4.0);

    // Read after the picker so a just-applied preset (which enables
    // the state) activates the sliders in this same frame.
    let enabled = state.enabled;
    ui.add_enabled(
        enabled,
        Slider::new(&mut state.brightness, MIN_ADJUSTMENT..=MAX_ADJUSTMENT)
            .text("Brightness")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| format!("{v:+.0}")),
    );
    ui.add_enabled(
        enabled,
        Slider::new(&mut state.contrast, MIN_ADJUSTMENT..=MAX_ADJUSTMENT)
            .text("Contrast")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| format!("{v:+.0}")),
    );
    ui.add_enabled(
        enabled,
        Slider::new(&mut state.saturation, MIN_ADJUSTMENT..=MAX_ADJUSTMENT)
            .text("Saturation")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| format!("{v:+.0}")),
    );
    ui.add_enabled(
        enabled,
        Slider::new(&mut state.blur_px, MIN_BLUR_PX..=MAX_BLUR_PX)
            .text("Blur")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| format!("{v:.0} px")),
    );

    // Export transparency: show the exact `-vf` fragment this state
    // contributes (verbatim chain), or the passthrough text.
    ui.add_space(4.0);
    ui.label(RichText::new(chain_preview_text_for_state(state)).small());

    ui.add_space(4.0);
    if ui.button("Reset").clicked() {
        state.reset();
    }

    state.sanitize();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(brightness: f32, contrast: f32, saturation: f32, blur_px: f32) -> EffectState {
        EffectState {
            brightness,
            contrast,
            saturation,
            blur_px,
            enabled: true,
        }
    }

    // --- state: defaults / sanitize / reset ------------------------------

    #[test]
    fn defaults_are_neutral_and_enabled() {
        let s = EffectState::default();
        assert_eq!(s.brightness, 0.0);
        assert_eq!(s.contrast, 0.0);
        assert_eq!(s.saturation, 0.0);
        assert_eq!(s.blur_px, 0.0);
        assert!(s.enabled);
        assert_eq!(EffectState::new(), s);
    }

    #[test]
    fn sanitize_clamps_each_field_into_range() {
        let mut s = state(150.0, -150.0, 101.0, 250.0);
        s.sanitize();
        assert_eq!(s.brightness, MAX_ADJUSTMENT);
        assert_eq!(s.contrast, MIN_ADJUSTMENT);
        assert_eq!(s.saturation, MAX_ADJUSTMENT);
        assert_eq!(s.blur_px, MAX_BLUR_PX);

        let mut s = state(-150.0, 150.0, -101.0, -5.0);
        s.sanitize();
        assert_eq!(s.brightness, MIN_ADJUSTMENT);
        assert_eq!(s.contrast, MAX_ADJUSTMENT);
        assert_eq!(s.saturation, MIN_ADJUSTMENT);
        assert_eq!(s.blur_px, MIN_BLUR_PX);
    }

    #[test]
    fn sanitize_leaves_in_range_values_unchanged() {
        let mut s = state(-100.0, 33.5, 100.0, 42.25);
        s.sanitize();
        assert_eq!(s, state(-100.0, 33.5, 100.0, 42.25));
    }

    #[test]
    fn sanitize_non_finite_falls_back_to_neutral_per_field() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut s = state(bad, bad, bad, bad);
            s.sanitize();
            assert_eq!(s.brightness, 0.0, "brightness {bad}");
            assert_eq!(s.contrast, 0.0, "contrast {bad}");
            assert_eq!(s.saturation, 0.0, "saturation {bad}");
            assert_eq!(s.blur_px, 0.0, "blur {bad}");
        }
        assert_eq!(clamp_brightness(f32::NAN), 0.0);
        assert_eq!(clamp_contrast(999.0), MAX_ADJUSTMENT);
        assert_eq!(clamp_saturation(-999.0), MIN_ADJUSTMENT);
        assert_eq!(clamp_blur_px(f32::INFINITY), 0.0);
    }

    #[test]
    fn sanitize_does_not_touch_enabled() {
        let mut s = state(999.0, 0.0, 0.0, 0.0);
        s.enabled = false;
        s.sanitize();
        assert!(!s.enabled);
        assert_eq!(s.brightness, MAX_ADJUSTMENT);
    }

    /// One row of the sanitize-field table: the `(input, expected)`
    /// slider-value quads (brightness, contrast, saturation, blur_px).
    type SanitizeFieldQuadCase = ([f32; 4], [f32; 4]);

    #[test]
    fn sanitize_effect_state_clamps_each_field_table() {
        // (input, expected) per field: brightness/contrast/saturation
        // mirror the builder's -100..=100 slider ranges, blur_px 0..=100;
        // non-finite -> neutral 0.0 per field.
        let cases: [SanitizeFieldQuadCase; 4] = [
            (
                [150.0, -150.0, 101.0, 250.0],
                [MAX_ADJUSTMENT, MIN_ADJUSTMENT, MAX_ADJUSTMENT, MAX_BLUR_PX],
            ),
            (
                [-150.0, 150.0, -101.0, -5.0],
                [MIN_ADJUSTMENT, MAX_ADJUSTMENT, MIN_ADJUSTMENT, MIN_BLUR_PX],
            ),
            (
                [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN],
                [0.0, 0.0, 0.0, 0.0],
            ),
            ([-100.0, 33.5, 100.0, 42.25], [-100.0, 33.5, 100.0, 42.25]),
        ];
        for (input, expected) in cases {
            let mut s = state(input[0], input[1], input[2], input[3]);
            sanitize_effect_state(&mut s);
            assert_eq!(
                s,
                state(expected[0], expected[1], expected[2], expected[3]),
                "input {input:?}"
            );
        }
        let mut disabled = state(999.0, 999.0, 999.0, 999.0);
        disabled.enabled = false;
        sanitize_effect_state(&mut disabled);
        assert!(!disabled.enabled);
    }

    #[test]
    fn sanitize_effect_state_is_idempotent() {
        let mut s = state(200.0, f32::NAN, -200.0, 999.0);
        sanitize_effect_state(&mut s);
        let once = s.clone();
        sanitize_effect_state(&mut s);
        assert_eq!(s, once);
        assert_eq!(s, state(MAX_ADJUSTMENT, 0.0, MIN_ADJUSTMENT, MAX_BLUR_PX));
        // The method and the free fn agree (same underlying clamp).
        let mut via_method = state(200.0, f32::NAN, -200.0, 999.0);
        via_method.sanitize();
        assert_eq!(s, via_method);
    }

    #[test]
    fn sanitize_effect_state_builder_output_unchanged_for_in_range_state() {
        let s = state(25.0, 20.0, -30.0, 4.0);
        let mut sanitized = s.clone();
        sanitize_effect_state(&mut sanitized);
        assert_eq!(sanitized, s, "in-range state is unchanged");
        assert_eq!(build_eq_filter(&sanitized), build_eq_filter(&s));
        assert_eq!(
            ffmpeg_filter_chain(std::slice::from_ref(&sanitized)).as_deref(),
            Some("eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4")
        );
        assert_eq!(
            ffmpeg_filter_chain(std::slice::from_ref(&sanitized)),
            ffmpeg_filter_chain(std::slice::from_ref(&s))
        );
    }

    #[test]
    fn reset_restores_defaults_including_enabled() {
        let mut s = state(80.0, -40.0, 25.0, 12.0);
        s.enabled = false;
        s.reset();
        assert_eq!(s, EffectState::default());
    }

    // --- preview adjust params -------------------------------------------

    #[test]
    fn preview_params_default_is_ffmpeg_neutral() {
        assert_eq!(EffectState::default().to_preview_adjust_params(), [0.0, 1.0, 1.0]);
    }

    #[test]
    fn preview_params_map_sliders_to_eq_units() {
        let p = state(50.0, 20.0, -30.0, 9.0).to_preview_adjust_params();
        assert!((p[0] - 0.5).abs() < 1e-6, "{p:?}");
        assert!((p[1] - 1.2).abs() < 1e-6, "{p:?}");
        assert!((p[2] - 0.7).abs() < 1e-6, "{p:?}");
    }

    #[test]
    fn preview_params_disabled_is_neutral_despite_values() {
        let mut s = state(50.0, 20.0, -30.0, 9.0);
        s.enabled = false;
        assert_eq!(s.to_preview_adjust_params(), [0.0, 1.0, 1.0]);
    }

    #[test]
    fn preview_params_sanitize_out_of_range_and_non_finite() {
        let p = state(999.0, -999.0, f32::NAN, 0.0).to_preview_adjust_params();
        assert!((p[0] - 1.0).abs() < 1e-6, "{p:?}");
        assert!((p[1] - 0.0).abs() < 1e-6, "{p:?}");
        assert!((p[2] - 1.0).abs() < 1e-6, "{p:?}");
    }

    // --- ffmpeg filter string --------------------------------------------

    #[test]
    fn build_filter_disabled_is_none() {
        let mut s = state(50.0, 20.0, -30.0, 4.0);
        s.enabled = false;
        assert_eq!(build_eq_filter(&s), None);
    }

    #[test]
    fn build_filter_defaults_is_none() {
        assert_eq!(build_eq_filter(&EffectState::default()), None);
        assert_eq!(build_eq_filter(&state(0.0, 0.0, 0.0, 0.0)), None);
    }

    #[test]
    fn build_filter_all_fields_exact_string() {
        let s = state(25.0, 20.0, -30.0, 4.0);
        assert_eq!(
            build_eq_filter(&s).as_deref(),
            Some("eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4")
        );
    }

    #[test]
    fn build_filter_omits_default_eq_params_individually() {
        assert_eq!(
            build_eq_filter(&state(-10.0, 0.0, 0.0, 0.0)).as_deref(),
            Some("eq=brightness=-0.1")
        );
        assert_eq!(
            build_eq_filter(&state(0.0, 20.0, 0.0, 0.0)).as_deref(),
            Some("eq=contrast=1.2")
        );
        assert_eq!(
            build_eq_filter(&state(0.0, 0.0, 50.0, 0.0)).as_deref(),
            Some("eq=saturation=1.5")
        );
    }

    #[test]
    fn build_filter_blur_only_emits_gblur_without_eq() {
        assert_eq!(
            build_eq_filter(&state(0.0, 0.0, 0.0, 2.5)).as_deref(),
            Some("gblur=sigma=2.5")
        );
    }

    #[test]
    fn build_filter_extremes_map_to_ffmpeg_bounds() {
        assert_eq!(
            build_eq_filter(&state(-100.0, -100.0, 100.0, 100.0)).as_deref(),
            Some("eq=brightness=-1:contrast=0:saturation=2,gblur=sigma=100")
        );
    }

    #[test]
    fn build_filter_sanitizes_copy_without_mutating_input() {
        let s = state(200.0, 0.0, 0.0, 999.0);
        assert_eq!(
            build_eq_filter(&s).as_deref(),
            Some("eq=brightness=1,gblur=sigma=100")
        );
        assert_eq!(s.brightness, 200.0, "input untouched");
        assert_eq!(s.blur_px, 999.0, "input untouched");
    }

    #[test]
    fn build_filter_non_finite_is_neutral_and_none() {
        let s = state(f32::NAN, f32::INFINITY, f32::NAN, f32::INFINITY);
        assert_eq!(build_eq_filter(&s), None);
    }

    #[test]
    fn build_filter_never_emits_hue_segment() {
        // No hue field exists; saturation must not leak into hue=h=...
        let filter = build_eq_filter(&state(10.0, 10.0, 80.0, 3.0)).expect("non-neutral");
        assert!(filter.contains("saturation="), "{filter}");
        assert!(!filter.contains("hue="), "{filter}");
    }

    // --- export filter chain (ffmpeg_filter_chain) -------------------------

    #[test]
    fn chain_empty_slice_is_none() {
        assert_eq!(ffmpeg_filter_chain(&[]), None);
    }

    #[test]
    fn chain_all_skipped_is_none() {
        // Disabled, neutral and non-finite (sanitized to neutral)
        // states are unsupported/inert here and contribute nothing.
        let mut disabled = state(50.0, 20.0, -30.0, 4.0);
        disabled.enabled = false;
        let states = [
            EffectState::default(),
            disabled,
            state(f32::NAN, f32::INFINITY, 0.0, 0.0),
        ];
        assert_eq!(ffmpeg_filter_chain(&states), None);
    }

    #[test]
    fn chain_single_state_exact_string() {
        let s = state(25.0, 20.0, -30.0, 4.0);
        assert_eq!(
            ffmpeg_filter_chain(&[s]).as_deref(),
            Some("eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4")
        );
    }

    #[test]
    fn chain_clamps_to_ffmpeg_bounds_and_formats_trimmed() {
        // Sliders clamp first, so eq lands in brightness -1..=1,
        // contrast 0..=2, saturation 0..=2 (within ffmpeg eq's
        // 0..=3), blur 999 -> sigma=100; numbers are %.4f-trimmed
        // ("1"/"0"/"2"/"100", never "1.0000").
        let s = state(200.0, -200.0, 200.0, 999.0);
        assert_eq!(
            ffmpeg_filter_chain(std::slice::from_ref(&s)).as_deref(),
            Some("eq=brightness=1:contrast=0:saturation=2,gblur=sigma=100")
        );
        assert_eq!(s.brightness, 200.0, "input slice untouched");
        assert_eq!(s.blur_px, 999.0, "input slice untouched");
        // Fractional values keep only their needed digits.
        assert_eq!(
            ffmpeg_filter_chain(&[state(10.0, 0.0, 0.0, 2.5)]).as_deref(),
            Some("eq=brightness=0.1,gblur=sigma=2.5")
        );
    }

    #[test]
    fn chain_preserves_slice_order() {
        let bright = state(10.0, 0.0, 0.0, 0.0);
        let blur = state(0.0, 0.0, 0.0, 3.0);
        assert_eq!(
            ffmpeg_filter_chain(&[bright.clone(), blur.clone()]).as_deref(),
            Some("eq=brightness=0.1,gblur=sigma=3")
        );
        assert_eq!(
            ffmpeg_filter_chain(&[blur, bright]).as_deref(),
            Some("gblur=sigma=3,eq=brightness=0.1")
        );
    }

    #[test]
    fn chain_skips_disabled_and_neutral_between_states() {
        let mut disabled = state(0.0, 0.0, 50.0, 9.0);
        disabled.enabled = false;
        let states = [
            state(10.0, 0.0, 0.0, 0.0),
            disabled,
            EffectState::default(),
            state(0.0, 0.0, 50.0, 0.0),
        ];
        assert_eq!(
            ffmpeg_filter_chain(&states).as_deref(),
            Some("eq=brightness=0.1,eq=saturation=1.5")
        );
    }

    #[test]
    fn chain_combined_exact_string() {
        let states = [
            state(25.0, 20.0, -30.0, 4.0),
            state(0.0, 0.0, 50.0, 0.0),
            state(0.0, 0.0, 0.0, 2.5),
        ];
        assert_eq!(
            ffmpeg_filter_chain(&states).as_deref(),
            Some(
                "eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4,\
                 eq=saturation=1.5,gblur=sigma=2.5"
            )
        );
    }

    #[test]
    fn chain_greyscale_via_saturation_zero_and_no_unsupported_tokens() {
        // No grayscale/sepia/invert/vignette/hue fields exist on
        // EffectState, so those kinds are skipped by construction;
        // greyscale is the existing saturation=-100 -> eq
        // saturation=0 approximation. Blur stays the documented
        // gblur mapping, never a boxblur token.
        let chain =
            ffmpeg_filter_chain(&[state(10.0, 10.0, -100.0, 3.0)]).expect("non-neutral");
        assert_eq!(chain, "eq=brightness=0.1:contrast=1.1:saturation=0,gblur=sigma=3");
        for token in ["hue=", "negate", "colorchannelmixer=", "vignette=", "boxblur="] {
            assert!(!chain.contains(token), "{token} in {chain}");
        }
    }

    // --- chain preview text (chain_preview_text / _for_state) ---------------

    #[test]
    fn chain_preview_empty_is_passthrough_exact() {
        assert_eq!(chain_preview_text(&[]), "No effects (passthrough)");
    }

    #[test]
    fn chain_preview_eq_effect_is_chain_verbatim() {
        let s = state(25.0, 0.0, 0.0, 0.0);
        let text = chain_preview_text(&[s.clone()]);
        assert!(text.contains("eq="), "{text}");
        // Verbatim `-vf` fragment: exactly what `ffmpeg_filter_chain`
        // returns, with no invented prefix or `scale=` segment.
        assert_eq!(text, ffmpeg_filter_chain(&[s]).expect("non-neutral"));
        assert_eq!(text, "eq=brightness=0.25");
    }

    #[test]
    fn chain_preview_disabled_is_passthrough() {
        let mut disabled = state(50.0, 20.0, -30.0, 4.0);
        disabled.enabled = false;
        assert_eq!(
            chain_preview_text(&[disabled]),
            "No effects (passthrough)"
        );
    }

    #[test]
    fn chain_preview_for_state_matches_slice_version() {
        let s = state(0.0, 20.0, 50.0, 0.0);
        assert_eq!(
            chain_preview_text_for_state(&s),
            chain_preview_text(std::slice::from_ref(&s))
        );
        assert_eq!(
            chain_preview_text_for_state(&s),
            "eq=contrast=1.2:saturation=1.5"
        );
        // Neutral and disabled single states preview as passthrough.
        assert_eq!(
            chain_preview_text_for_state(&EffectState::default()),
            "No effects (passthrough)"
        );
        let mut disabled = s.clone();
        disabled.enabled = false;
        assert_eq!(
            chain_preview_text_for_state(&disabled),
            "No effects (passthrough)"
        );
    }

    // --- preview cache-key fingerprints (T1109 Phase 1) ---------------------

    #[test]
    fn fingerprint_empty_disabled_and_neutral_agree_and_none_visible() {
        // The empty fingerprint is the FNV-1a offset basis itself:
        // hashing "" (the None chain) never enters the loop.
        let empty = effects_fingerprint(&[]);
        assert_eq!(empty, FNV1A64_OFFSET_BASIS);
        assert_eq!(empty, 0xcbf29ce484222325_u64);
        assert!(!has_visible_effects(&[]));

        let mut disabled_full = state(50.0, 20.0, -30.0, 4.0);
        disabled_full.enabled = false;
        let disabled_default = EffectState {
            enabled: false,
            ..Default::default()
        };
        let inert: Vec<Vec<EffectState>> = vec![
            vec![EffectState::default()],
            vec![state(0.0, 0.0, 0.0, 0.0)],
            vec![disabled_full.clone()],
            vec![disabled_default],
            vec![disabled_full, EffectState::default()],
            // Non-finite values sanitize to neutral on the copy.
            vec![state(f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN)],
        ];
        for effects in &inert {
            assert_eq!(effects_fingerprint(effects), empty, "{effects:?}");
            assert_eq!(effects_chain_fingerprint(effects), empty, "{effects:?}");
            assert!(!has_visible_effects(effects), "{effects:?}");
            assert_eq!(ffmpeg_filter_chain(effects), None, "{effects:?}");
        }
    }

    #[test]
    fn fingerprint_is_stable_across_calls_and_alias_agrees() {
        let effects = [
            state(25.0, 20.0, -30.0, 4.0),
            state(0.0, 0.0, 50.0, 0.0),
        ];
        let first = effects_fingerprint(&effects);
        // No per-process/per-instance randomness: repeated calls and
        // the chain-named alias all agree (unlike a RandomState-
        // seeded hasher, there is nothing to re-seed).
        for _ in 0..3 {
            assert_eq!(effects_fingerprint(&effects), first);
            assert_eq!(effects_chain_fingerprint(&effects), first);
        }
        assert_eq!(effects_chain_fingerprint(&[]), effects_fingerprint(&[]));
        assert!(has_visible_effects(&effects));
        // Pinned known value: FNV-1a 64 of "eq=brightness=0.1".
        // Guards the constants/algorithm against silent drift.
        assert_eq!(
            effects_fingerprint(&[state(10.0, 0.0, 0.0, 0.0)]),
            0xcb4dc15c9bb62585_u64
        );
    }

    #[test]
    fn fingerprint_flips_on_any_param_change_and_on_disable() {
        let base = state(10.0, 20.0, 30.0, 2.0);
        let base_fp = effects_fingerprint(&[base.clone()]);
        assert!(has_visible_effects(&[base.clone()]));

        // One field at a time, each still in range and each
        // changing the formatted chain.
        let variants = [
            state(20.0, 20.0, 30.0, 2.0), // brightness
            state(10.0, 30.0, 30.0, 2.0), // contrast
            state(10.0, 20.0, 40.0, 2.0), // saturation
            state(10.0, 20.0, 30.0, 3.0), // blur
        ];
        let mut fps = vec![base_fp];
        for variant in &variants {
            let fp = effects_fingerprint(std::slice::from_ref(variant));
            assert_ne!(fp, base_fp, "{variant:?}");
            assert!(has_visible_effects(std::slice::from_ref(variant)));
            fps.push(fp);
        }
        // All five (base + one-field variants) are pairwise distinct.
        for (i, a) in fps.iter().enumerate() {
            for b in &fps[i + 1..] {
                assert_ne!(a, b);
            }
        }

        // Disabling the same state collapses it to the empty fingerprint.
        let mut disabled = base;
        disabled.enabled = false;
        assert_eq!(effects_fingerprint(&[disabled.clone()]), effects_fingerprint(&[]));
        assert!(!has_visible_effects(&[disabled]));
    }

    #[test]
    fn fingerprint_order_matters_only_when_the_chain_order_does() {
        let bright = state(10.0, 0.0, 0.0, 0.0);
        let blur = state(0.0, 0.0, 0.0, 3.0);
        let forward = [bright.clone(), blur.clone()];
        let swapped = [blur.clone(), bright.clone()];
        // Premise: the chains themselves differ by order...
        assert_ne!(ffmpeg_filter_chain(&forward), ffmpeg_filter_chain(&swapped));
        // ...so the chain-hashed fingerprints differ.
        assert_ne!(effects_fingerprint(&forward), effects_fingerprint(&swapped));

        // Inserting/swapping inert states leaves the chain (and so
        // the fingerprint) unchanged.
        let mut disabled = state(0.0, 0.0, 50.0, 9.0);
        disabled.enabled = false;
        let with_inert = [bright.clone(), disabled, EffectState::default(), blur.clone()];
        assert_eq!(ffmpeg_filter_chain(&with_inert), ffmpeg_filter_chain(&forward));
        assert_eq!(effects_fingerprint(&with_inert), effects_fingerprint(&forward));
        assert!(has_visible_effects(&with_inert));
    }

    #[test]
    fn has_visible_effects_mirrors_chain_presence() {
        let mut disabled = state(0.0, 0.0, 50.0, 0.0);
        disabled.enabled = false;
        let cases: Vec<Vec<EffectState>> = vec![
            vec![],
            vec![EffectState::default()],
            vec![disabled.clone()],
            vec![state(10.0, 0.0, 0.0, 0.0)],
            vec![state(0.0, 0.0, 0.0, 2.5)],
            vec![disabled, state(0.0, 0.0, 50.0, 0.0)],
            vec![state(f32::NAN, 0.0, 0.0, 0.0)],
        ];
        for effects in &cases {
            let visible = has_visible_effects(effects);
            assert_eq!(visible, ffmpeg_filter_chain(effects).is_some(), "{effects:?}");
            // Inert cases share the empty fingerprint; visible ones
            // (all verified distinct from the offset basis) do not.
            if visible {
                assert_ne!(effects_fingerprint(effects), effects_fingerprint(&[]));
            } else {
                assert_eq!(effects_fingerprint(effects), effects_fingerprint(&[]));
            }
        }
    }

    #[test]
    fn effect_chain_is_active_disabled_and_neutral_are_inactive() {
        // Disabled is inactive even with non-neutral values.
        let mut disabled = state(10.0, 0.0, 0.0, 0.0);
        disabled.enabled = false;
        assert!(!effect_chain_is_active(&disabled));
        assert!(!effect_chain_is_active_for(&[disabled]));

        // Enabled-but-neutral is inactive.
        assert!(!effect_chain_is_active(&EffectState::default()));
        assert!(!effect_chain_is_active(&state(0.0, 0.0, 0.0, 0.0)));
        assert!(!effect_chain_is_active_for(&[EffectState::default()]));
    }

    #[test]
    fn effect_chain_is_active_enabled_brightness_is_active() {
        let bright = state(10.0, 0.0, 0.0, 0.0);
        assert!(effect_chain_is_active(&bright));
        assert!(effect_chain_is_active_for(std::slice::from_ref(&bright)));
        assert!(effect_chain_is_active_for(&[bright]));
    }

    #[test]
    fn effect_chain_is_active_for_empty_slice_is_inactive() {
        assert!(!effect_chain_is_active_for(&[]));
    }

    #[test]
    fn preview_request_key_flips_with_source_time_and_effects() {
        let time_bits = 1.5_f64.to_bits();
        let bright10 = [state(10.0, 0.0, 0.0, 0.0)];
        let base = preview_request_key("clip.mp4", time_bits, &bright10);

        // Stable across calls.
        assert_eq!(preview_request_key("clip.mp4", time_bits, &bright10), base);
        // Each component flips the key.
        assert_ne!(
            preview_request_key("other.mp4", time_bits, &bright10),
            base
        );
        assert_ne!(
            preview_request_key("clip.mp4", 2.5_f64.to_bits(), &bright10),
            base
        );
        assert_ne!(
            preview_request_key(
                "clip.mp4",
                time_bits,
                &[state(20.0, 0.0, 0.0, 0.0)]
            ),
            base
        );
        assert_ne!(preview_request_key("clip.mp4", time_bits, &[]), base);
        assert_ne!(
            preview_request_key(
                "clip.mp4",
                time_bits,
                &[state(0.0, 0.0, 0.0, 3.0)] // blur instead of brightness
            ),
            base
        );

        // Inert effects share the no-effects key at the same source/time.
        let mut disabled = state(10.0, 0.0, 0.0, 0.0);
        disabled.enabled = false;
        assert_eq!(
            preview_request_key("clip.mp4", time_bits, &[disabled]),
            preview_request_key("clip.mp4", time_bits, &[])
        );
        assert_eq!(
            preview_request_key(
                "clip.mp4",
                time_bits,
                &[EffectState::default()]
            ),
            preview_request_key("clip.mp4", time_bits, &[])
        );
    }

    // --- preset library (EFFECT_PRESETS) -----------------------------------

    #[test]
    fn presets_count_names_unique_described_and_in_range() {
        assert_eq!(EFFECT_PRESETS.len(), 8);
        assert_eq!(
            preset_names(),
            vec![
                "Vivid",
                "Muted",
                "Mono",
                "Soft Blur",
                "Bright",
                "Dark Moody",
                "Faded",
                "Neutral",
            ]
        );
        // Names unique (case-insensitively, matching `preset_by_name`)
        // and every preset carries a non-empty description.
        for (index, preset) in EFFECT_PRESETS.iter().enumerate() {
            assert!(!preset.name.trim().is_empty(), "preset #{index} name");
            assert!(
                !preset.description.trim().is_empty(),
                "{} description",
                preset.name
            );
            for other in &EFFECT_PRESETS[index + 1..] {
                assert!(
                    !preset.name.eq_ignore_ascii_case(other.name),
                    "duplicate preset names {} / {}",
                    preset.name,
                    other.name
                );
            }
        }
        // Presets must already be in range: sanitizing a clone changes
        // nothing (this also rejects non-finite values, which
        // `sanitize` would rewrite to neutral `0.0`).
        for preset in EFFECT_PRESETS {
            let mut clean = preset.state.clone();
            clean.sanitize();
            assert_eq!(clean, preset.state, "{} not in range", preset.name);
            assert!(preset.state.enabled, "{} enabled", preset.name);
            assert!(
                (MIN_ADJUSTMENT..=MAX_ADJUSTMENT).contains(&preset.state.brightness),
                "{} brightness",
                preset.name
            );
            assert!(
                (MIN_ADJUSTMENT..=MAX_ADJUSTMENT).contains(&preset.state.contrast),
                "{} contrast",
                preset.name
            );
            assert!(
                (MIN_ADJUSTMENT..=MAX_ADJUSTMENT).contains(&preset.state.saturation),
                "{} saturation",
                preset.name
            );
            assert!(
                (MIN_BLUR_PX..=MAX_BLUR_PX).contains(&preset.state.blur_px),
                "{} blur_px",
                preset.name
            );
        }
    }

    #[test]
    fn builtin_preset_count_equals_preset_names_len_and_is_nonzero() {
        assert_eq!(builtin_preset_count(), preset_names().len());
        assert_eq!(builtin_preset_count(), EFFECT_PRESETS.len());
        assert!(builtin_preset_count() > 0);
    }

    /// One expected built-in preset row (T984): `(name, brightness,
    /// contrast, saturation, blur_px)` with only the named fields
    /// differing from neutral.
    type PresetExpectedCase<'a> = (&'a str, f32, f32, f32, f32);

    #[test]
    fn presets_have_the_specified_values() {
        // (name, brightness, contrast, saturation, blur_px): only the
        // named fields differ from neutral; there is no Warm preset
        // because there is no warmth/hue field. Values are the
        // intentional T984 alignment to the `color.rs` counterparts
        // (see the `EFFECT_PRESETS` docs): Muted saturation is now
        // color's -40 (was -30), Soft Blur sigma is now Soft Glow's
        // 1.5 (was 6), Dark Moody mirrors Moody's -15/+25, and Faded
        // is Faded Film's exact +8/-18/-20 (was rounded +10/-20/-20).
        let expected: [PresetExpectedCase<'_>; 8] = [
            ("Vivid", 0.0, 15.0, 40.0, 0.0),
            ("Muted", 0.0, 0.0, -40.0, 0.0),
            ("Mono", 0.0, 0.0, -100.0, 0.0),
            ("Soft Blur", 0.0, 0.0, 0.0, 1.5),
            ("Bright", 25.0, 0.0, 0.0, 0.0),
            ("Dark Moody", -15.0, 25.0, 0.0, 0.0),
            ("Faded", 8.0, -18.0, -20.0, 0.0),
            ("Neutral", 0.0, 0.0, 0.0, 0.0),
        ];
        for (name, brightness, contrast, saturation, blur_px) in expected {
            let preset = preset_by_name(name).expect("built-in preset");
            assert_eq!(
                preset.state,
                state(brightness, contrast, saturation, blur_px),
                "{name}"
            );
        }
    }

    #[test]
    fn presets_align_with_color_counterparts() {
        // T984 dedupe (one direction, minimal): the set fields of each
        // sourced effects preset must equal the same fields of its
        // `color::LOOK_PRESETS` counterpart — intentional alignment,
        // guarded here because `EFFECT_PRESETS` cannot be derived from
        // `color.rs` at compile time (`to_effect_state` is not const).
        // Fields left neutral in an effects preset are omitted slices
        // of the counterpart, not divergences; `Bright` and `Neutral`
        // have no counterpart and are not covered here.
        let look =
            |id: &str| crate::color::preset_by_id(id).expect("color counterpart preset");
        let fx = |name: &str| {
            preset_by_name(name)
                .expect("built-in preset")
                .state
                .clone()
        };

        let vibrant = look("color-vibrant");
        let vivid = fx("Vivid");
        assert_eq!(vivid.contrast, vibrant.contrast, "Vivid/Vibrant contrast");
        assert_eq!(
            vivid.saturation, vibrant.saturation,
            "Vivid/Vibrant saturation"
        );

        let muted = fx("Muted");
        assert_eq!(
            muted.saturation,
            look("color-muted").saturation,
            "Muted saturation"
        );

        let mono = fx("Mono");
        assert_eq!(
            mono.saturation,
            look("color-bw-classic").saturation,
            "Mono saturation"
        );

        let soft_blur = fx("Soft Blur");
        assert_eq!(
            soft_blur.blur_px,
            look("stylized-soft-glow").blur_px,
            "Soft Blur blur_px"
        );

        let moody = look("mood-moody");
        let dark_moody = fx("Dark Moody");
        assert_eq!(
            dark_moody.brightness, moody.brightness,
            "Dark Moody brightness"
        );
        assert_eq!(dark_moody.contrast, moody.contrast, "Dark Moody contrast");

        let faded_film = look("vintage-faded-film");
        let faded = fx("Faded");
        assert_eq!(faded.brightness, faded_film.brightness, "Faded brightness");
        assert_eq!(faded.contrast, faded_film.contrast, "Faded contrast");
        assert_eq!(
            faded.saturation, faded_film.saturation,
            "Faded saturation"
        );
    }

    #[test]
    fn preset_by_name_is_case_insensitive_and_trims() {
        for query in ["Vivid", "vivid", "VIVID", "  Vivid  ", "\tvIvId\n"] {
            assert_eq!(
                preset_by_name(query).map(|preset| preset.name),
                Some("Vivid"),
                "{query:?}"
            );
        }
        assert_eq!(
            preset_by_name("  soft blur ").map(|preset| preset.name),
            Some("Soft Blur")
        );
        assert_eq!(
            preset_by_name("DARK MOODY").map(|preset| preset.name),
            Some("Dark Moody")
        );
        // The returned reference is the built-in entry itself.
        assert_eq!(preset_by_name("mono"), EFFECT_PRESETS.get(2));
    }

    #[test]
    fn preset_by_name_misses_unknown_empty_and_warm() {
        for query in ["", "   ", "vividd", "Vivid!", "Warm", "warm"] {
            assert_eq!(preset_by_name(query), None, "{query:?}");
        }
    }

    /// One preset-name lookup row: `(query, expected index)` for
    /// [`builtin_preset_index_by_name`] / [`user_preset_by_name`].
    type PresetNameIndexCase<'a> = (&'a str, Option<usize>);

    #[test]
    fn builtin_preset_index_by_name_is_case_insensitive_and_trims() {
        let cases: &[PresetNameIndexCase<'_>] = &[
            ("Vivid", Some(0)),
            ("vivid", Some(0)),
            ("VIVID", Some(0)),
            ("  Vivid  ", Some(0)),
            ("\tvIvId\n", Some(0)),
            ("Muted", Some(1)),
            ("mono", Some(2)),
            ("  soft blur ", Some(3)),
            ("SOFT BLUR", Some(3)),
            ("Bright", Some(4)),
            ("DARK MOODY", Some(5)),
            ("  dark moody\t", Some(5)),
            ("Faded", Some(6)),
            ("neutral", Some(7)),
            ("NEUTRAL\n", Some(7)),
        ];
        for (query, expected) in cases {
            assert_eq!(
                builtin_preset_index_by_name(query),
                *expected,
                "{query:?}"
            );
        }
    }

    #[test]
    fn builtin_preset_index_by_name_misses_unknown_empty_and_warm() {
        // Exact name (after trim/case), not a substring.
        for query in ["", "   ", "vividd", "Vivid!", "Viv", "Warm", "warm"] {
            assert_eq!(builtin_preset_index_by_name(query), None, "{query:?}");
        }
    }

    #[test]
    fn builtin_preset_index_by_name_agrees_with_preset_by_name_and_preset_names() {
        let names = preset_names();
        assert_eq!(names.len(), builtin_preset_count());
        for (index, name) in names.iter().enumerate() {
            for query in [name.to_string(), name.to_lowercase(), name.to_uppercase()] {
                let query = format!("  {query}  ");
                assert_eq!(
                    builtin_preset_index_by_name(&query),
                    Some(index),
                    "{query:?}"
                );
                assert_eq!(
                    preset_by_name(&query),
                    EFFECT_PRESETS.get(index),
                    "{query:?}"
                );
            }
            assert_eq!(names[index], EFFECT_PRESETS[index].name);
        }
    }

    #[test]
    fn builtin_preset_at_boundaries_first_last_len_and_max() {
        let len = builtin_preset_count();
        assert!(len > 0);
        assert_eq!(len, EFFECT_PRESETS.len());
        assert_eq!(len, preset_names().len());

        // First index.
        assert_eq!(builtin_preset_at(0), EFFECT_PRESETS.get(0));
        assert_eq!(
            builtin_preset_at(0).map(|preset| preset.name),
            Some("Vivid")
        );

        // Last valid index.
        assert_eq!(builtin_preset_at(len - 1), EFFECT_PRESETS.get(len - 1));
        assert_eq!(
            builtin_preset_at(len - 1).map(|preset| preset.name),
            Some("Neutral")
        );
        assert_eq!(
            builtin_preset_at(len - 1).map(|preset| preset.name),
            Some(preset_names()[len - 1])
        );

        // One past the end and the largest possible index: no panic.
        assert_eq!(builtin_preset_at(len), None);
        assert_eq!(builtin_preset_at(usize::MAX), None);
    }

    #[test]
    fn builtin_preset_at_agrees_with_preset_by_name_preset_names() {
        // Index i is preset_names()[i]: the preset at i is exactly
        // the one preset_by_name finds for that name (and the
        // EFFECT_PRESETS entry at i).
        for (index, name) in preset_names().iter().enumerate() {
            assert_eq!(
                builtin_preset_at(index),
                preset_by_name(name),
                "{index} {name}"
            );
            assert_eq!(
                builtin_preset_at(index),
                EFFECT_PRESETS.get(index),
                "{index} {name}"
            );
            assert_eq!(
                builtin_preset_at(index).map(|preset| preset.name),
                Some(*name),
                "{index} {name}"
            );
            assert_eq!(builtin_preset_index_by_name(name), Some(index));
        }
    }

    #[test]
    fn apply_preset_overwrites_all_fields_and_enables() {
        let mut s = state(77.0, -66.0, 55.0, 44.0);
        s.enabled = false;
        let vivid = preset_by_name("Vivid").expect("built-in preset");
        apply_preset(&mut s, vivid);
        // Wholesale replacement: blur cleared (the previous blur of
        // 44 does not merge), every field equals the preset's, and the
        // previously disabled state is enabled again.
        assert_eq!(s, vivid.state);
        assert_eq!(s.blur_px, 0.0);
        assert!(s.enabled);

        // Every built-in preset lands exactly on its own state when
        // applied to a dirty, disabled starting state.
        for preset in EFFECT_PRESETS {
            let mut dirty = state(90.0, -80.0, 70.0, 33.0);
            dirty.enabled = false;
            apply_preset(&mut dirty, preset);
            assert_eq!(dirty, preset.state, "{}", preset.name);
        }
    }

    #[test]
    fn apply_preset_forces_enabled_and_sanitizes_custom_preset() {
        let custom = EffectPreset {
            name: "Custom",
            description: "Out-of-range test preset",
            state: EffectState {
                brightness: 150.0,
                contrast: -150.0,
                saturation: 999.0,
                blur_px: 250.0,
                enabled: false,
            },
        };
        let mut s = EffectState::default();
        apply_preset(&mut s, &custom);
        assert_eq!(s, state(100.0, -100.0, 100.0, 100.0));
        assert!(s.enabled);
    }

    #[test]
    fn neutral_preset_is_the_identity() {
        let neutral = preset_by_name("Neutral").expect("built-in preset");
        assert_eq!(neutral.state, EffectState::default());
        let mut s = state(80.0, -40.0, 25.0, 12.0);
        s.enabled = false;
        apply_preset(&mut s, neutral);
        assert_eq!(s, EffectState::default());
        // A neutral (but enabled) state contributes no filter segment.
        assert_eq!(ffmpeg_filter_chain(&[neutral.state.clone()]), None);
    }

    #[test]
    fn mono_preset_chain_yields_saturation_zero_token() {
        let mono = preset_by_name("Mono").expect("built-in preset");
        let chain = ffmpeg_filter_chain(&[mono.state.clone()]).expect("non-neutral");
        assert!(chain.contains("saturation=0"), "{chain}");
        assert_eq!(chain, "eq=saturation=0");
        assert!(!chain.contains("hue="), "{chain}");
    }

    // --- standalone JSON persistence (effects_to_json / effects_from_json) --

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "openreel-effects-test-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn json_roundtrip_preserves_disabled_neutral_and_values() {
        let mut disabled = state(-50.0, 12.5, -25.0, 2.5);
        disabled.enabled = false;
        let states = vec![
            EffectState::default(),
            disabled,
            state(33.5, -20.0, 40.0, 0.0),
        ];
        let json = effects_to_json(&states);
        // Pretty output carrying exactly the standalone keys.
        assert!(json.contains('\n'), "pretty JSON expected:\n{json}");
        for key in ["brightness", "contrast", "saturation", "blur_px", "enabled"] {
            assert!(json.contains(&format!("\"{key}\"")), "{key} in {json}");
        }
        assert!(json.contains("\"enabled\": false"), "{json}");
        // In-range states (neutral and disabled included) round-trip
        // exactly.
        assert_eq!(effects_from_json(&json), Ok(states));
    }

    #[test]
    fn json_empty_array_roundtrips() {
        assert_eq!(effects_to_json(&[]), "[]");
        assert_eq!(effects_from_json("[]"), Ok(Vec::new()));
        assert_eq!(effects_from_json("  [  ]\n"), Ok(Vec::new()));
        assert_eq!(
            effects_from_json(&effects_to_json(&[])),
            Ok(Vec::new())
        );
    }

    #[test]
    fn json_partial_entries_default_to_neutral() {
        let parsed = effects_from_json(
            r#"[{"brightness": 25}, {"enabled": false}, {}, {"blur_px": 4, "unknown": [1, 2]}]"#,
        )
        .expect("partial entries parse");
        let disabled_default = EffectState {
            enabled: false,
            ..Default::default()
        };
        assert_eq!(
            parsed,
            vec![
                state(25.0, 0.0, 0.0, 0.0),
                disabled_default,
                EffectState::default(),
                // Unknown keys are ignored; everything else neutral.
                state(0.0, 0.0, 0.0, 4.0),
            ]
        );
    }

    #[test]
    fn json_bad_json_and_non_array_are_err() {
        for bad in ["", "{ not json !!!", "[{\"brightness\": 1},]", "tru"] {
            assert!(effects_from_json(bad).is_err(), "{bad:?}");
        }
        // Well-formed JSON of the wrong top-level shape is also Err.
        for bad in ["{}", "42", "\"effects\"", "null"] {
            let err = effects_from_json(bad).expect_err("non-array must fail");
            assert!(err.contains("array"), "{bad:?} -> {err}");
        }
    }

    #[test]
    fn json_wrong_field_types_err_naming_the_index() {
        let err = effects_from_json(r#"[{"brightness": "high"}]"#)
            .expect_err("string brightness must fail");
        assert!(err.contains("effects[0]"), "{err}");
        assert!(err.contains("brightness"), "{err}");

        let err = effects_from_json(
            r#"[{"brightness": 1}, {"blur_px": true}]"#,
        )
        .expect_err("boolean blur_px must fail");
        assert!(err.contains("effects[1]"), "{err}");
        assert!(err.contains("blur_px"), "{err}");

        let err = effects_from_json(r#"[{"enabled": "yes"}]"#)
            .expect_err("string enabled must fail");
        assert!(err.contains("effects[0].enabled"), "{err}");

        // A present-but-null numeric field is a wrong type, not
        // "missing".
        let err = effects_from_json(r#"[{"contrast": null}]"#)
            .expect_err("null contrast must fail");
        assert!(err.contains("effects[0].contrast"), "{err}");

        // A non-object entry fails at its own index.
        let err = effects_from_json(r#"[{"brightness": 1}, 42]"#)
            .expect_err("non-object entry must fail");
        assert!(err.contains("effects[1]"), "{err}");
    }

    #[test]
    fn json_load_sanitizes_out_of_range_values() {
        let parsed = effects_from_json(
            r#"[{"brightness": 999, "contrast": -999, "saturation": 999, "blur_px": 999, "enabled": false}, {"blur_px": -5}]"#,
        )
        .expect("out-of-range numbers parse and clamp");
        let mut clamped = state(100.0, -100.0, 100.0, 100.0);
        clamped.enabled = false;
        assert_eq!(parsed, vec![clamped, EffectState::default()]);

        // Saving sanitizes a copy too: 999 persists as the clamped
        // value, and the caller's slice is left untouched.
        let dirty = state(999.0, 0.0, 0.0, 999.0);
        let reparsed = effects_from_json(&effects_to_json(&[dirty.clone()]))
            .expect("saved JSON parses");
        assert_eq!(reparsed, vec![state(100.0, 0.0, 0.0, 100.0)]);
        assert_eq!(dirty.brightness, 999.0, "input untouched");
        assert_eq!(dirty.blur_px, 999.0, "input untouched");
    }

    #[test]
    fn json_path_roundtrip_and_missing_parent_is_err() {
        let dir = temp_dir("path-roundtrip");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("effects.json");

        let mut disabled = state(-10.0, 0.0, 50.0, 3.0);
        disabled.enabled = false;
        let states = vec![EffectState::default(), disabled];
        save_effects_to_path(&path, &states).expect("save effects");
        let text = std::fs::read_to_string(&path).expect("effects file written");
        assert_eq!(text, effects_to_json(&states));
        assert_eq!(load_effects_from_path(&path), Ok(states));

        // The caller owns the parent dir: saving into a missing one
        // fails instead of creating it.
        let orphan = dir.join("no-such-subdir").join("effects.json");
        assert!(save_effects_to_path(&orphan, &[]).is_err());
        assert!(!orphan.exists());

        // A missing file is an Err, not a silent default.
        assert!(load_effects_from_path(&dir.join("absent.json")).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- user preset persistence (T1742, migration 3.6.1) ----------------

    fn user_preset(name: &str, preset_state: EffectState) -> UserEffectPreset {
        UserEffectPreset {
            name: name.to_string(),
            state: preset_state,
        }
    }

    #[test]
    fn user_presets_path_pure_core_precedence_and_fallbacks() {
        // APPDATA wins over XDG_CONFIG_HOME and home.
        assert_eq!(
            user_presets_path_with(
                Some(Path::new("/appdata")),
                Some(Path::new("/xdg-config")),
                Some(Path::new("/home/u")),
            ),
            Path::new("/appdata")
                .join("openeditor")
                .join(USER_PRESETS_FILE_NAME)
        );
        // XDG_CONFIG_HOME next, then <home>/.config/openeditor.
        assert_eq!(
            user_presets_path_with(None, Some(Path::new("/xdg-config")), Some(Path::new("/home/u"))),
            Path::new("/xdg-config")
                .join("openeditor")
                .join(USER_PRESETS_FILE_NAME)
        );
        assert_eq!(
            user_presets_path_with(None, None, Some(Path::new("/home/u"))),
            Path::new("/home/u")
                .join(".config")
                .join("openeditor")
                .join(USER_PRESETS_FILE_NAME)
        );
        // No usable env at all: a relative fallback, never empty.
        let bare = user_presets_path_with(None, None, None);
        assert_eq!(
            bare,
            PathBuf::from(".config")
                .join("openeditor")
                .join(USER_PRESETS_FILE_NAME)
        );
        assert!(!bare.as_os_str().is_empty());
        // The env-reading wrapper keeps the documented file name.
        let path = user_presets_path();
        assert!(!path.as_os_str().is_empty());
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some(USER_PRESETS_FILE_NAME)
        );
        assert!(path.ends_with(USER_PRESETS_FILE_NAME), "{path:?}");
    }

    #[test]
    fn user_preset_save_load_roundtrip_in_temp_dir() {
        let dir = temp_dir("user-presets-roundtrip");
        // Nested path: the parent directories do not exist yet and
        // save_user_presets must create them (settings.rs pattern).
        let path = dir.join("nested").join("deep").join(USER_PRESETS_FILE_NAME);

        let mut disabled = state(-50.0, 12.5, -25.0, 2.5);
        disabled.enabled = false;
        // Out-of-range state: persisted sanitized, input untouched.
        let dirty = state(999.0, 0.0, 0.0, 999.0);
        let presets = vec![
            UserEffectPreset::new("My Look", state(25.0, 20.0, -30.0, 4.0)),
            user_preset("Off", disabled.clone()),
            user_preset("Clamped", dirty.clone()),
        ];
        save_user_presets(&path, &presets).expect("save user presets");

        let text = std::fs::read_to_string(&path).expect("user presets file written");
        assert!(text.contains('\n'), "pretty JSON expected:\n{text}");
        assert!(text.contains("\"My Look\""), "{text}");
        assert!(text.contains("\"state\""), "{text}");
        assert!(text.contains("\"brightness\""), "{text}");
        assert!(text.contains("\"enabled\": false"), "{text}");
        // Savings clamps: the dirty preset persists as clamped values.
        assert!(text.contains("100.0"), "{text}");

        let expected = vec![
            user_preset("My Look", state(25.0, 20.0, -30.0, 4.0)),
            user_preset("Off", disabled),
            user_preset("Clamped", state(100.0, 0.0, 0.0, 100.0)),
        ];
        assert_eq!(load_user_presets(&path), Ok(expected));
        assert_eq!(dirty.brightness, 999.0, "input untouched");
        assert_eq!(dirty.blur_px, 999.0, "input untouched");

        // Saving again over the existing file succeeds (the atomic
        // rename-over-existing path, exercised on Windows too).
        let replacement = vec![user_preset("Only", EffectState::default())];
        save_user_presets(&path, &replacement).expect("re-save user presets");
        assert_eq!(load_user_presets(&path), Ok(replacement));

        // An empty preset list round-trips as an empty file.
        save_user_presets(&path, &[]).expect("save empty user presets");
        assert_eq!(load_user_presets(&path), Ok(Vec::new()));

        // A blank name is rejected and writes nothing.
        let blank = vec![user_preset("   ", EffectState::default())];
        let err = save_user_presets(&path, &blank).expect_err("blank name must fail");
        assert!(err.contains("presets[0].name"), "{err}");
        assert!(err.contains(&path.display().to_string()), "{err}");
        assert_eq!(
            load_user_presets(&path),
            Ok(Vec::new()),
            "previous (empty) content untouched by the rejected save"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_presets_missing_file_is_ok_empty() {
        let dir = temp_dir("user-presets-missing");
        // Parent dir itself does not exist: still Ok(empty), the
        // documented first-run case.
        let missing = dir.join("no-such-dir").join(USER_PRESETS_FILE_NAME);
        assert_eq!(load_user_presets(&missing), Ok(Vec::new()));

        std::fs::create_dir_all(&dir).expect("create temp dir");
        assert_eq!(
            load_user_presets(&dir.join(USER_PRESETS_FILE_NAME)),
            Ok(Vec::new())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One malformed-user-presets row: `(file contents, expected
    /// error needle)`.
    type MalformedPresetCase<'a> = (&'a str, &'a str);

    #[test]
    fn user_presets_malformed_is_err_naming_the_path() {
        let dir = temp_dir("user-presets-malformed");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join(USER_PRESETS_FILE_NAME);
        let path_text = path.display().to_string();

        let cases: &[MalformedPresetCase<'_>] = &[
            ("{ not json !!!", "JSON"),
            ("", "JSON"),
            ("{}", "array"),
            ("42", "array"),
            ("[42]", "presets[0]"),
            (r#"[{"state": {}}]"#, "presets[0].name"),
            (r#"[{"name": 42, "state": {}}]"#, "presets[0].name"),
            (r#"[{"name": "  ", "state": {}}]"#, "presets[0].name"),
            (r#"[{"name": "x"}]"#, "presets[0].state"),
            (
                r#"[{"name": "x", "state": {"brightness": "high"}}]"#,
                "presets[0].state.brightness",
            ),
            (
                r#"[{"name": "x", "state": {"enabled": "yes"}}]"#,
                "presets[0].state.enabled",
            ),
            (
                r#"[{"name": "ok", "state": {}}, {"name": "y", "state": []}]"#,
                "presets[1].state",
            ),
        ];
        for (contents, needle) in cases {
            std::fs::write(&path, contents).expect("write malformed presets");
            let err = load_user_presets(&path).expect_err("malformed presets must fail");
            assert!(err.contains(&path_text), "{contents:?} -> {err}");
            assert!(err.contains(needle), "{contents:?} -> {err}");
        }

        // Unknown keys are ignored, missing state fields default
        // neutral, and out-of-range state values clamp on load.
        std::fs::write(
            &path,
            r#"[{"name": "Loose", "extra": 1, "state": {"brightness": 999}}]"#,
        )
        .expect("write loose presets");
        assert_eq!(
            load_user_presets(&path),
            Ok(vec![user_preset("Loose", state(100.0, 0.0, 0.0, 0.0))])
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn upsert_user_preset_replaces_by_name_case_insensitively() {
        let mut presets = vec![
            user_preset("Alpha", state(10.0, 0.0, 0.0, 0.0)),
            user_preset("Beta", state(0.0, 20.0, 0.0, 0.0)),
        ];

        // Same name, different case: replaced in place (position
        // and order preserved), adopting the new spelling/state.
        upsert_user_preset(
            &mut presets,
            user_preset("ALPHA", state(-15.0, 0.0, 3.0, 0.0)),
        );
        assert_eq!(
            presets,
            vec![
                user_preset("ALPHA", state(-15.0, 0.0, 3.0, 0.0)),
                user_preset("Beta", state(0.0, 20.0, 0.0, 0.0)),
            ]
        );

        // Surrounding whitespace is trimmed for matching on both
        // sides, so this replaces Beta rather than appending.
        upsert_user_preset(
            &mut presets,
            user_preset("  beta  ", state(0.0, -5.0, 0.0, 1.0)),
        );
        assert_eq!(presets.len(), 2);
        assert_eq!(presets[1], user_preset("  beta  ", state(0.0, -5.0, 0.0, 1.0)));

        // A new name appends at the end.
        upsert_user_preset(
            &mut presets,
            user_preset("Gamma", state(0.0, 0.0, 0.0, 2.0)),
        );
        assert_eq!(presets.len(), 3);
        assert_eq!(presets[2].name, "Gamma");

        // Blank names are not stored.
        upsert_user_preset(&mut presets, user_preset("   ", EffectState::default()));
        upsert_user_preset(&mut presets, user_preset("", EffectState::default()));
        assert_eq!(presets.len(), 3);
    }

    #[test]
    fn remove_user_preset_matches_case_insensitively_and_reports() {
        let mut presets = vec![
            user_preset("Alpha", state(10.0, 0.0, 0.0, 0.0)),
            user_preset("Beta", state(0.0, 20.0, 0.0, 0.0)),
            user_preset("Gamma", state(0.0, 0.0, 0.0, 2.0)),
        ];

        // Case-insensitive, trimmed; order of the survivors kept.
        assert!(remove_user_preset(&mut presets, "  beta "));
        assert_eq!(
            presets,
            vec![
                user_preset("Alpha", state(10.0, 0.0, 0.0, 0.0)),
                user_preset("Gamma", state(0.0, 0.0, 0.0, 2.0)),
            ]
        );

        // Missing and blank names report false and change nothing.
        assert!(!remove_user_preset(&mut presets, "Beta"));
        assert!(!remove_user_preset(&mut presets, ""));
        assert!(!remove_user_preset(&mut presets, "   "));
        assert_eq!(presets.len(), 2);

        assert!(remove_user_preset(&mut presets, "ALPHA"));
        assert!(remove_user_preset(&mut presets, "gamma"));
        assert!(presets.is_empty());
        assert!(!remove_user_preset(&mut presets, "Alpha"));
    }

    #[test]
    fn clear_user_presets_returns_count_and_leaves_builtins_untouched() {
        let builtin_before = preset_names();
        let mut presets = vec![
            user_preset("Alpha", state(10.0, 0.0, 0.0, 0.0)),
            user_preset("Beta", state(0.0, 20.0, 0.0, 0.0)),
            user_preset("Gamma", state(0.0, 0.0, 0.0, 2.0)),
        ];
        assert_eq!(user_preset_count(&presets), 3);

        // Clearing reports how many were removed and empties the Vec.
        assert_eq!(clear_user_presets(&mut presets), 3);
        assert!(presets.is_empty());
        assert_eq!(user_preset_count(&presets), 0);

        // A second clear on the empty Vec removes nothing.
        assert_eq!(clear_user_presets(&mut presets), 0);
        assert!(presets.is_empty());

        // The built-in EFFECT_PRESETS table is untouched.
        assert_eq!(preset_names(), builtin_before);
        assert_eq!(preset_names().len(), EFFECT_PRESETS.len());
    }

    /// One user-preset-names row: `(input names, expected sorted
    /// names)`.
    type PresetNamesCase<'a> = (&'a [&'a str], &'a [&'a str]);

    #[test]
    fn user_preset_names_sorted_trims_dedupes_first_spelling_and_sorts_lowercase() {
        // (input names, expected sorted names): trimming, blank
        // skipping, case-insensitive de-duplication with the first
        // spelling winning, and lowercase-key ordering (raw spelling
        // order would put "Beta"/"Gamma" before "alpha").
        let cases: &[PresetNamesCase<'_>] = &[
            (&[], &[]),
            (&["", "   ", "\t\n"], &[]),
            (&["Only"], &["Only"]),
            (
                &["  Beta  ", "alpha", "BETA", "Gamma", "", "Alpha ", "delta"],
                &["alpha", "Beta", "delta", "Gamma"],
            ),
            (&["zebra", "Apple", "banana"], &["Apple", "banana", "zebra"]),
            // First spelling wins even when a later duplicate differs
            // in case and surrounding whitespace.
            (&["  vivid ", "VIVID", "Vivid"], &["vivid"]),
        ];
        for (input, expected) in cases {
            let presets: Vec<UserEffectPreset> = input
                .iter()
                .map(|name| user_preset(name, EffectState::default()))
                .collect();
            assert_eq!(
                user_preset_names_sorted(&presets),
                expected.iter().map(|name| (*name).to_string()).collect::<Vec<_>>(),
                "input {input:?}"
            );
            // The slice is untouched: stored names stay verbatim.
            assert_eq!(
                presets
                    .iter()
                    .map(|preset| preset.name.as_str())
                    .collect::<Vec<_>>(),
                *input,
                "input {input:?}"
            );
        }
    }

    #[test]
    fn user_preset_by_name_is_case_insensitive_trimmed_first_index_table() {
        let presets = vec![
            user_preset("  Alpha  ", EffectState::default()),
            user_preset("Beta", EffectState::default()),
            user_preset("gamma", EffectState::default()),
            // Hand-edited duplicate: only the first index is reported.
            user_preset("BETA", EffectState::default()),
            user_preset("Soft Focus", EffectState::default()),
            user_preset("   ", EffectState::default()),
        ];
        let cases: &[PresetNameIndexCase<'_>] = &[
            ("Alpha", Some(0)),
            ("  alpha ", Some(0)),
            ("ALPHA", Some(0)),
            ("beta", Some(1)),
            ("  BETA  ", Some(1)),
            ("Gamma", Some(2)),
            ("GAMMA\n", Some(2)),
            ("soft focus", Some(4)),
            ("  SOFT FOCUS\t", Some(4)),
            ("", None),
            // A blank query never matches, not even the blank entry.
            ("   ", None),
            ("Warm", None),
            // Exact name (after trim/case), not a substring — unlike
            // `search_effect_presets`.
            ("alph", None),
            ("Beta!", None),
        ];
        for (query, expected) in cases {
            assert_eq!(user_preset_by_name(&presets, query), *expected, "{query:?}");
        }
        assert_eq!(user_preset_by_name(&[], "Alpha"), None);
        assert_eq!(user_preset_by_name(&[], ""), None);
        // Lookup is pure: stored names stay verbatim.
        assert_eq!(presets[0].name, "  Alpha  ");
        assert_eq!(presets.len(), 6);
    }

    // --- model::Effect <-> EffectState mapping (T1372) ---------------------

    /// One `(key, value)` model-effect param supplied to [`model_fx`].
    type ModelFxParam<'a> = (&'a str, serde_json::Value);

    fn model_fx(
        effect_type: &str,
        params: Vec<ModelFxParam<'_>>,
        enabled: bool,
    ) -> crate::model::Effect {
        crate::model::Effect {
            id: "fx-1".to_string(),
            effect_type: effect_type.to_string(),
            params: params
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
            enabled,
            metadata: None,
            extra: std::collections::BTreeMap::new(),
        }
    }

    fn model_param(effect: &crate::model::Effect, key: &str) -> f64 {
        effect
            .params
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .expect("numeric model param")
    }

    fn assert_approx(actual: f32, expected: f32, what: &str) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "{what}: {actual} != {expected}"
        );
    }

    #[test]
    fn model_brightness_is_percentage_points_and_roundtrips() {
        // Saved-project units: brightness `value` is percentage points
        // 1:1 with the slider (the web inspector slider is -100..=100
        // direct), NOT the normalised `eq` fraction used at the
        // filter-preset boundary — so the w5 fixture's 0.1 is 0.1
        // points here, and a visible lift is written as e.g. 20.
        let fx = model_fx("brightness", vec![("value", serde_json::json!(20))], true);
        let bright_state = effect_state_from_model(&fx).expect("known kind");
        assert_eq!(bright_state, state(20.0, 0.0, 0.0, 0.0));
        let tiny = model_fx(
            "brightness",
            vec![("value", serde_json::json!(0.1))],
            true,
        );
        assert_approx(
            effect_state_from_model(&tiny).expect("known").brightness,
            0.1,
            "brightness 0.1",
        );

        // Inverse + full round trip (kind/params/enabled preserved;
        // the id comes back empty — the documented sentinel).
        let back = model_effects_from_state(&[bright_state.clone()]);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].effect_type, "brightness");
        assert_eq!(model_param(&back[0], "value"), 20.0);
        assert!(back[0].enabled);
        assert_eq!(back[0].id, "", "empty-id sentinel, reminted on apply");
        assert_eq!(back[0].metadata, None);
        assert!(back[0].extra.is_empty());
        assert_eq!(effect_state_from_model(&back[0]), Some(bright_state));
    }

    #[test]
    fn model_contrast_and_saturation_are_multipliers_and_roundtrip() {
        // Contrast/saturation `value` is an eq-style multiplier with
        // neutral 1 (inspector slider 0..=200 shows value * 100).
        let contrast = model_fx("contrast", vec![("value", serde_json::json!(1.25))], true);
        let cstate = effect_state_from_model(&contrast).expect("known kind");
        assert_approx(cstate.contrast, 25.0, "contrast 1.25");
        assert_eq!(cstate.brightness, 0.0);
        assert_eq!(cstate.saturation, 0.0);
        let cback = model_effects_from_state(&[cstate.clone()]);
        assert_eq!(cback.len(), 1);
        assert_eq!(cback[0].effect_type, "contrast");
        assert_approx(model_param(&cback[0], "value") as f32, 1.25, "contrast back");
        assert_eq!(effect_state_from_model(&cback[0]), Some(cstate));

        let saturation = model_fx(
            "saturation",
            vec![("value", serde_json::json!(0.7))],
            true,
        );
        let sstate = effect_state_from_model(&saturation).expect("known kind");
        assert_approx(sstate.saturation, -30.0, "saturation 0.7");
        assert_eq!(sstate.brightness, 0.0);
        assert_eq!(sstate.contrast, 0.0);
        let sback = model_effects_from_state(&[sstate.clone()]);
        assert_eq!(sback.len(), 1);
        assert_eq!(sback[0].effect_type, "saturation");
        assert_approx(
            model_param(&sback[0], "value") as f32,
            0.7,
            "saturation back",
        );
        assert_eq!(effect_state_from_model(&sback[0]), Some(sstate));
    }

    #[test]
    fn model_blur_radius_maps_to_blur_px_sigma_and_roundtrips() {
        // `radius` is px 0..=100 (inspector direct); auxiliary params
        // such as the web `type: "gaussian"` are ignored, not emitted
        // back (single primary param, gaussian by construction).
        let fx = model_fx(
            "blur",
            vec![
                ("radius", serde_json::json!(2.5)),
                ("type", serde_json::json!("gaussian")),
            ],
            true,
        );
        let blur_state = effect_state_from_model(&fx).expect("known kind");
        assert_eq!(blur_state, state(0.0, 0.0, 0.0, 2.5));
        assert_eq!(
            build_eq_filter(&blur_state).as_deref(),
            Some("gblur=sigma=2.5")
        );

        let back = model_effects_from_state(&[blur_state]);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].effect_type, "blur");
        assert_eq!(model_param(&back[0], "radius"), 2.5);
        assert_eq!(back[0].params.len(), 1, "only the primary param");
    }

    #[test]
    fn model_grayscale_amount_maps_to_saturation_and_roundtrips() {
        // Full grayscale (`amount: 1`, also the missing-param engine
        // default) is the existing saturation=-100 approximation.
        let full = model_fx("grayscale", vec![("amount", serde_json::json!(1))], true);
        let gray_state = effect_state_from_model(&full).expect("known kind");
        assert_eq!(gray_state, state(0.0, 0.0, -100.0, 0.0));
        assert_eq!(
            build_eq_filter(&gray_state).as_deref(),
            Some("eq=saturation=0")
        );
        let back = model_effects_from_state(&[gray_state]);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].effect_type, "grayscale");
        assert_eq!(model_param(&back[0], "amount"), 1.0);
        assert_eq!(
            effect_state_from_model(&back[0]),
            Some(state(0.0, 0.0, -100.0, 0.0))
        );

        // Partial amount scales saturation proportionally; the way
        // back it is a plain saturation effect (eq-equivalent, kind
        // normalised — documented), and the state is then stable.
        let half = model_fx(
            "grayscale",
            vec![("amount", serde_json::json!(0.5))],
            true,
        );
        let half_state = effect_state_from_model(&half).expect("known kind");
        assert_approx(half_state.saturation, -50.0, "grayscale 0.5");
        let half_back = model_effects_from_state(&[half_state.clone()]);
        assert_eq!(half_back.len(), 1);
        assert_eq!(half_back[0].effect_type, "saturation");
        assert_approx(
            model_param(&half_back[0], "value") as f32,
            0.5,
            "grayscale half back as saturation",
        );
        assert_eq!(effect_state_from_model(&half_back[0]), Some(half_state));

        // Missing amount defaults to full grayscale (engine default 1);
        // an explicit 0 is a known but neutral state.
        let missing = model_fx("grayscale", vec![], true);
        assert_eq!(
            effect_state_from_model(&missing),
            Some(state(0.0, 0.0, -100.0, 0.0))
        );
        let zero = model_fx("grayscale", vec![("amount", serde_json::json!(0))], true);
        assert_eq!(
            effect_state_from_model(&zero),
            Some(state(0.0, 0.0, 0.0, 0.0))
        );

        // Saturation -100 from a saturation effect normalises to the
        // grayscale kind on the way back (documented, eq-identical).
        let sat0 = model_fx("saturation", vec![("value", serde_json::json!(0))], true);
        let sat0_state = effect_state_from_model(&sat0).expect("known kind");
        assert_eq!(sat0_state.saturation, -100.0);
        let sat0_back = model_effects_from_state(&[sat0_state]);
        assert_eq!(sat0_back[0].effect_type, "grayscale");
        assert_eq!(model_param(&sat0_back[0], "amount"), 1.0);
    }

    #[test]
    fn model_unknown_kinds_are_none_and_skipped_never_coerced() {
        for kind in [
            "sepia",
            "invert",
            "hue",
            "hue-saturation",
            "vignette",
            "grain",
            "film-grain",
            "sharpen",
            // T2720: deliberate exclusion, not an unknown kind.
            "chromaKey",
            "eq",
            "temperature",
            "",
            "Brightness",
            "BLUR",
            " brightness",
        ] {
            let fx = model_fx(
                kind,
                vec![
                    ("value", serde_json::json!(20)),
                    ("amount", serde_json::json!(1)),
                    ("radius", serde_json::json!(5)),
                    ("saturation", serde_json::json!(0)),
                ],
                true,
            );
            assert_eq!(effect_state_from_model(&fx), None, "{kind:?}");
        }

        // Slice form filters unknowns out, preserving order and
        // including disabled known effects.
        let effects = vec![
            model_fx("sepia", vec![("amount", serde_json::json!(1))], true),
            model_fx("brightness", vec![("value", serde_json::json!(10))], true),
            model_fx("hue-saturation", vec![("saturation", serde_json::json!(0))], true),
            model_fx("blur", vec![("radius", serde_json::json!(3))], false),
        ];
        let states = effect_states_from_model(&effects);
        assert_eq!(states.len(), 2);
        assert_eq!(states[0], state(10.0, 0.0, 0.0, 0.0));
        assert_eq!(states[1].blur_px, 3.0);
        assert!(!states[1].enabled, "disabled known effect preserved");
        assert_eq!(effect_states_from_model(&[]), Vec::new());
    }

    #[test]
    fn model_missing_and_wrong_typed_params_fall_back_to_neutral() {
        // Engine-style defaults: a known kind with no usable numeric
        // param is still Some(neutral-on-that-field), never None.
        for (kind, key) in [
            ("brightness", "value"),
            ("contrast", "value"),
            ("saturation", "value"),
            ("blur", "radius"),
        ] {
            let missing = model_fx(kind, vec![], true);
            assert_eq!(
                effect_state_from_model(&missing),
                Some(EffectState::default()),
                "{kind} missing {key}"
            );
            let wrong = model_fx(
                kind,
                vec![(key, serde_json::json!("20"))],
                true,
            );
            assert_eq!(
                effect_state_from_model(&wrong),
                Some(EffectState::default()),
                "{kind} string {key}"
            );
            let null = model_fx(kind, vec![(key, serde_json::Value::Null)], true);
            assert_eq!(
                effect_state_from_model(&null),
                Some(EffectState::default()),
                "{kind} null {key}"
            );
        }
        // Wrong primary key is simply missing (no alias coercion):
        // a brightness effect carrying `radius` stays neutral.
        let wrong_key = model_fx(
            "brightness",
            vec![("radius", serde_json::json!(50))],
            true,
        );
        assert_eq!(
            effect_state_from_model(&wrong_key),
            Some(EffectState::default())
        );
    }

    /// One clamp-via-sanitize row: `(model effect, expected state)`.
    type ModelClampCase = (crate::model::Effect, EffectState);

    #[test]
    fn model_params_clamp_via_sanitize() {
        let cases: Vec<ModelClampCase> = vec![
            (
                model_fx("brightness", vec![("value", serde_json::json!(999))], true),
                state(100.0, 0.0, 0.0, 0.0),
            ),
            (
                model_fx("brightness", vec![("value", serde_json::json!(-999))], true),
                state(-100.0, 0.0, 0.0, 0.0),
            ),
            (
                // Multiplier 3 -> slider 200 -> clamped to 100.
                model_fx("contrast", vec![("value", serde_json::json!(3))], true),
                state(0.0, 100.0, 0.0, 0.0),
            ),
            (
                model_fx("contrast", vec![("value", serde_json::json!(-1))], true),
                state(0.0, -100.0, 0.0, 0.0),
            ),
            (
                model_fx("saturation", vec![("value", serde_json::json!(999))], true),
                state(0.0, 0.0, 100.0, 0.0),
            ),
            (
                model_fx("blur", vec![("radius", serde_json::json!(999))], true),
                state(0.0, 0.0, 0.0, 100.0),
            ),
            (
                model_fx("blur", vec![("radius", serde_json::json!(-5))], true),
                state(0.0, 0.0, 0.0, 0.0),
            ),
            (
                model_fx("grayscale", vec![("amount", serde_json::json!(2))], true),
                state(0.0, 0.0, -100.0, 0.0),
            ),
            (
                model_fx("grayscale", vec![("amount", serde_json::json!(-1))], true),
                state(0.0, 0.0, 0.0, 0.0),
            ),
        ];
        for (fx, expected) in cases {
            assert_eq!(
                effect_state_from_model(&fx),
                Some(expected),
                "{} {:?}",
                fx.effect_type,
                fx.params
            );
        }

        // The inverse sanitizes on a copy too.
        let dirty = state(999.0, 0.0, 0.0, 999.0);
        let back = model_effects_from_state(&[dirty.clone()]);
        assert_eq!(back.len(), 2);
        assert_eq!(model_param(&back[0], "value"), 100.0);
        assert_eq!(model_param(&back[1], "radius"), 100.0);
        assert_eq!(dirty.brightness, 999.0, "input untouched");
        assert_eq!(dirty.blur_px, 999.0, "input untouched");
    }

    #[test]
    fn model_disabled_is_preserved_both_ways_but_neutral_emits_nothing() {
        let fx = model_fx("contrast", vec![("value", serde_json::json!(1.2))], false);
        let disabled_state = effect_state_from_model(&fx).expect("known kind");
        assert!(!disabled_state.enabled);
        assert_approx(disabled_state.contrast, 20.0, "disabled contrast value kept");
        // ...and inert for the filter builders, as everywhere else.
        assert_eq!(build_eq_filter(&disabled_state), None);
        assert_eq!(ffmpeg_filter_chain(&[disabled_state.clone()]), None);

        let back = model_effects_from_state(&[disabled_state]);
        assert_eq!(back.len(), 1);
        assert!(!back[0].enabled);
        assert_eq!(back[0].effect_type, "contrast");

        // Fully neutral states (enabled or not) emit no model effect:
        // there is no non-neutral field to name.
        assert_eq!(model_effects_from_state(&[]), Vec::new());
        assert_eq!(
            model_effects_from_state(&[EffectState::default()]),
            Vec::new()
        );
        let disabled_neutral = EffectState {
            enabled: false,
            ..Default::default()
        };
        assert_eq!(model_effects_from_state(&[disabled_neutral]), Vec::new());
    }

    #[test]
    fn state_to_model_explodes_fields_in_fixed_order_with_empty_ids() {
        let combined = state(25.0, 20.0, -30.0, 4.0);
        let effects = model_effects_from_state(&[combined]);
        assert_eq!(effects.len(), 4);
        assert_eq!(effects[0].effect_type, "brightness");
        assert_eq!(model_param(&effects[0], "value"), 25.0);
        assert_eq!(effects[1].effect_type, "contrast");
        assert_approx(
            model_param(&effects[1], "value") as f32,
            1.2,
            "contrast value",
        );
        assert_eq!(effects[2].effect_type, "saturation");
        assert_approx(
            model_param(&effects[2], "value") as f32,
            0.7,
            "saturation value",
        );
        assert_eq!(effects[3].effect_type, "blur");
        assert_eq!(model_param(&effects[3], "radius"), 4.0);
        for effect in &effects {
            assert_eq!(effect.id, "", "empty-id sentinel (remint on apply)");
            assert!(effect.enabled);
            assert_eq!(effect.metadata, None);
            assert!(effect.extra.is_empty());
            assert_eq!(effect.params.len(), 1);
        }

        // The exploded form converts back state-for-state (one
        // single-field state per model effect, as documented).
        let back = effect_states_from_model(&effects);
        assert_eq!(
            back,
            vec![
                state(25.0, 0.0, 0.0, 0.0),
                state(0.0, 20.0, 0.0, 0.0),
                state(0.0, 0.0, -30.0, 0.0),
                state(0.0, 0.0, 0.0, 4.0),
            ]
        );

        // Slice order for multiple states, skipping neutral ones.
        let mut disabled_blur = state(0.0, 0.0, 0.0, 2.0);
        disabled_blur.enabled = false;
        let multi = model_effects_from_state(&[
            EffectState::default(),
            state(-10.0, 0.0, 0.0, 0.0),
            disabled_blur,
        ]);
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].effect_type, "brightness");
        assert!(multi[0].enabled);
        assert_eq!(multi[1].effect_type, "blur");
        assert!(!multi[1].enabled);
    }

    #[test]
    fn model_each_kind_roundtrips_through_state() {
        // model -> state -> model -> state is a fixed point, and the
        // first hop preserves kind + primary param for every known
        // kind (grayscale at full amount; saturation stays saturation
        // except at the -100/grayscale normalisation point).
        let originals = vec![
            model_fx("brightness", vec![("value", serde_json::json!(-35))], true),
            model_fx("contrast", vec![("value", serde_json::json!(0.85))], true),
            model_fx("saturation", vec![("value", serde_json::json!(1.6))], false),
            model_fx(
                "blur",
                vec![("radius", serde_json::json!(7.5))],
                true,
            ),
            model_fx("grayscale", vec![("amount", serde_json::json!(1))], true),
        ];
        for original in &originals {
            let roundtrip_state = effect_state_from_model(original).expect("known kind");
            let back = model_effects_from_state(std::slice::from_ref(&roundtrip_state));
            assert_eq!(back.len(), 1, "{}", original.effect_type);
            assert_eq!(back[0].effect_type, original.effect_type);
            assert_eq!(back[0].enabled, original.enabled);
            assert_eq!(back[0].params.len(), 1);
            let (key, value) = original.params.iter().next().expect("one param");
            assert_approx(
                model_param(&back[0], key) as f32,
                value.as_f64().expect("numeric") as f32,
                key,
            );
            assert_eq!(effect_state_from_model(&back[0]), Some(roundtrip_state));
        }
    }

    // --- effect_state_for_clip (T1996) --------------------------------------
    //
    // Fixtures mirror `model_fx` above for the bridged entries and
    // the literal ProjectFile/Track/Clip construction used by the
    // `templates` tests for the surrounding project shell.

    fn clip_with_effects(id: &str, effects: Vec<crate::model::Effect>) -> crate::model::Clip {
        crate::model::Clip {
            id: id.to_string(),
            media_id: "media-1".to_string(),
            track_id: "track-1".to_string(),
            start_time: 0.0,
            duration: 1.0,
            in_point: 0.0,
            out_point: 1.0,
            effects,
            audio_effects: Vec::new(),
            transform: crate::model::Transform::default(),
            blend_mode: None,
            blend_opacity: None,
            color_grading: None,
            volume: 1.0,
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
            extra: std::collections::BTreeMap::new(),
        }
    }

    fn track_with_clips(id: &str, clips: Vec<crate::model::Clip>) -> crate::model::Track {
        crate::model::Track {
            id: id.to_string(),
            track_type: crate::model::TrackType::Video,
            mode: Some("standard".to_string()),
            role: None,
            name: id.to_string(),
            clips,
            transitions: Vec::new(),
            locked: false,
            hidden: false,
            muted: false,
            solo: false,
            sync_lock: None,
            solo_safe: None,
            group_id: None,
            audio_rack: None,
            plugin_rack: None,
            output: None,
            automation: None,
            automation_mode: None,
            sends: None,
            surround_pan: None,
            extra: std::collections::BTreeMap::new(),
        }
    }

    fn project_with_tracks(tracks: Vec<crate::model::Track>) -> crate::model::ProjectFile {
        crate::model::ProjectFile {
            version: crate::model::SCHEMA_VERSION.to_string(),
            minimum_reader_version: None,
            capabilities: None,
            project: crate::model::Project {
            linked_compositions: None,
                multicam_sources: Vec::new(),
                masks: Vec::new(),
                id: "project-1".to_string(),
                name: "Project".to_string(),
                created_at: 111,
                modified_at: 222,
                settings: crate::model::ProjectSettings {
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
                    extra: std::collections::BTreeMap::new(),
                },
                media_library: crate::model::MediaLibrary {
                    items: Vec::new(),
                    ingest_preset: None,
                    desktop_ingest: None,
                    extra: std::collections::BTreeMap::new(),
                },
                timeline: crate::model::Timeline {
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
                    extra: std::collections::BTreeMap::new(),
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
                extra: std::collections::BTreeMap::new(),
            },
            extra: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn for_clip_folds_bridged_entries_into_one_state_across_tracks() {
        let file = project_with_tracks(vec![
            track_with_clips("track-1", vec![clip_with_effects("clip-a", vec![])]),
            track_with_clips(
                "track-2",
                vec![clip_with_effects(
                    "clip-b",
                    vec![
                        model_fx("brightness", vec![("value", serde_json::json!(20))], true),
                        // Unknown kinds are skipped by the bridge, not coerced.
                        model_fx("sepia", vec![("amount", serde_json::json!(1))], true),
                        model_fx("contrast", vec![("value", serde_json::json!(1.25))], true),
                        model_fx("saturation", vec![("value", serde_json::json!(0.5))], true),
                        model_fx("blur", vec![("radius", serde_json::json!(3))], true),
                    ],
                )],
            ),
        ]);
        // Every field of the combined state comes from its own
        // single-field bridged entry (contrast 1.25 -> 25,
        // saturation 0.5 -> -50), not just the first entry.
        let expected = state(20.0, 25.0, -50.0, 3.0);
        assert_eq!(effect_state_for_clip(&file, "clip-b"), Some(expected.clone()));
        // The lookup id is trimmed.
        assert_eq!(effect_state_for_clip(&file, "  clip-b  "), Some(expected));
        // A found clip with no effects at all seeds nothing.
        assert_eq!(effect_state_for_clip(&file, "clip-a"), None);
    }

    #[test]
    fn for_clip_blank_missing_and_unknown_only_yield_none() {
        let mut audio_only = clip_with_effects("clip-audio", vec![]);
        audio_only.audio_effects.push(model_fx(
            "brightness",
            vec![("value", serde_json::json!(20))],
            true,
        ));
        let file = project_with_tracks(vec![track_with_clips(
            "track-1",
            vec![
                audio_only,
                clip_with_effects(
                    "clip-sepia",
                    vec![model_fx(
                        "sepia",
                        vec![("amount", serde_json::json!(1))],
                        true,
                    )],
                ),
                clip_with_effects(
                    " clip-padded ",
                    vec![model_fx(
                        "blur",
                        vec![("radius", serde_json::json!(2))],
                        true,
                    )],
                ),
            ],
        )]);
        assert_eq!(effect_state_for_clip(&file, ""), None);
        assert_eq!(effect_state_for_clip(&file, "   "), None);
        assert_eq!(effect_state_for_clip(&file, "missing"), None);
        // Only `effects` are bridged; `audio_effects` never seed it.
        assert_eq!(effect_state_for_clip(&file, "clip-audio"), None);
        assert_eq!(effect_state_for_clip(&file, "clip-sepia"), None);
        // Stored ids are trimmed for comparison, but matching
        // stays case-sensitive.
        assert_eq!(
            effect_state_for_clip(&file, "clip-padded"),
            Some(state(0.0, 0.0, 0.0, 2.0))
        );
        assert_eq!(effect_state_for_clip(&file, "CLIP-PADDED"), None);
    }

    #[test]
    fn for_clip_neutral_disabled_duplicates_and_first_match_rules() {
        // A known kind converting to a neutral state is still
        // Some (with that entry's `enabled`), mirroring
        // `effect_state_from_model`; disabled values survive.
        let neutral = project_with_tracks(vec![track_with_clips(
            "track-1",
            vec![clip_with_effects(
                "clip-n",
                vec![model_fx(
                    "brightness",
                    vec![("value", serde_json::json!(0))],
                    false,
                )],
            )],
        )]);
        assert_eq!(
            effect_state_for_clip(&neutral, "clip-n"),
            Some(EffectState {
                enabled: false,
                ..EffectState::default()
            })
        );

        let mut disabled_contrast = state(0.0, 25.0, 0.0, 0.0);
        disabled_contrast.enabled = false;
        let disabled = project_with_tracks(vec![track_with_clips(
            "track-1",
            vec![clip_with_effects(
                "clip-d",
                vec![model_fx(
                    "contrast",
                    vec![("value", serde_json::json!(1.25))],
                    false,
                )],
            )],
        )]);
        assert_eq!(
            effect_state_for_clip(&disabled, "clip-d"),
            Some(disabled_contrast)
        );

        // Duplicate entries: the first non-neutral value per field
        // wins, and `enabled` comes from the first known entry.
        let mut dup_expected = state(10.0, 0.0, 0.0, 2.0);
        dup_expected.enabled = false;
        let dup = project_with_tracks(vec![track_with_clips(
            "track-1",
            vec![clip_with_effects(
                "clip-dup",
                vec![
                    model_fx("blur", vec![("radius", serde_json::json!(2))], false),
                    model_fx("blur", vec![("radius", serde_json::json!(5))], true),
                    model_fx("brightness", vec![("value", serde_json::json!(10))], true),
                    model_fx("brightness", vec![("value", serde_json::json!(20))], true),
                ],
            )],
        )]);
        assert_eq!(effect_state_for_clip(&dup, "clip-dup"), Some(dup_expected));

        // Duplicate clip ids across tracks: first match wins.
        let duplicated = project_with_tracks(vec![
            track_with_clips(
                "track-1",
                vec![clip_with_effects(
                    "clip-x",
                    vec![model_fx(
                        "brightness",
                        vec![("value", serde_json::json!(10))],
                        true,
                    )],
                )],
            ),
            track_with_clips(
                "track-2",
                vec![clip_with_effects(
                    "clip-x",
                    vec![model_fx(
                        "brightness",
                        vec![("value", serde_json::json!(99))],
                        true,
                    )],
                )],
            ),
        ]);
        assert_eq!(
            effect_state_for_clip(&duplicated, "clip-x"),
            Some(state(10.0, 0.0, 0.0, 0.0))
        );
    }

    // --- clip entry animation builders (T1667, migration 3.6.2 partial) --

    fn anim(kind: ClipAnimationKind, duration_sec: f64, ease: AnimationEase) -> ClipAnimation {
        ClipAnimation::new(kind, duration_sec, ease)
    }

    fn sample_approx(actual: AnimationSample, expected: AnimationSample, what: &str) {
        assert_approx(actual.alpha, expected.alpha, &format!("{what} alpha"));
        assert_approx(
            actual.offset_x_px,
            expected.offset_x_px,
            &format!("{what} offset_x_px"),
        );
        assert_approx(
            actual.offset_y_px,
            expected.offset_y_px,
            &format!("{what} offset_y_px"),
        );
        assert_approx(actual.scale, expected.scale, &format!("{what} scale"));
    }

    /// One easing-table row: `(ease, expected progress at the
    /// sampled times)`.
    type EaseExpectationsCase = (AnimationEase, [f32; 5]);

    #[test]
    fn animation_progress_easing_table() {
        // Duration 2s; times 0 / 0.5 / 1.0 / 1.5 / 2.0 -> raw
        // 0 / 0.25 / 0.5 / 0.75 / 1. Cubic expectations:
        // EaseIn t^3, EaseOut 1-(1-t)^3, EaseInOut 4t^3 below 0.5
        // and 1-(-2t+2)^3/2 at/above it.
        let times = [0.0, 0.5, 1.0, 1.5, 2.0];
        let table: [EaseExpectationsCase; 4] = [
            (AnimationEase::Linear, [0.0, 0.25, 0.5, 0.75, 1.0]),
            (AnimationEase::EaseIn, [0.0, 0.015625, 0.125, 0.421875, 1.0]),
            (AnimationEase::EaseOut, [0.0, 0.578125, 0.875, 0.984375, 1.0]),
            (AnimationEase::EaseInOut, [0.0, 0.0625, 0.5, 0.9375, 1.0]),
        ];
        for (ease, expected) in table {
            let a = anim(ClipAnimationKind::Fade, 2.0, ease);
            for (t, want) in times.iter().zip(expected.iter()) {
                assert_approx(
                    animation_progress(&a, *t),
                    *want,
                    &format!("{ease:?} at {t}s"),
                );
            }
        }
    }

    #[test]
    fn animation_progress_clamps_and_degenerate_inputs() {
        // Out-of-range times clamp to the ends for every ease.
        for ease in [
            AnimationEase::Linear,
            AnimationEase::EaseIn,
            AnimationEase::EaseOut,
            AnimationEase::EaseInOut,
        ] {
            let a = anim(ClipAnimationKind::Fade, 2.0, ease);
            assert_approx(animation_progress(&a, -1.0), 0.0, "negative time");
            assert_approx(animation_progress(&a, f64::NEG_INFINITY), 0.0, "-inf time");
            assert_approx(animation_progress(&a, 99.0), 1.0, "past end");
            assert_approx(animation_progress(&a, f64::INFINITY), 1.0, "+inf time");
            assert_approx(animation_progress(&a, f64::NAN), 0.0, "NaN time");
        }
        // Degenerate durations complete instantly for t >= 0, and
        // stay at 0 before the entry.
        for bad_duration in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let a = anim(ClipAnimationKind::Fade, bad_duration, AnimationEase::Linear);
            assert_approx(animation_progress(&a, 0.0), 1.0, "degenerate at 0");
            assert_approx(animation_progress(&a, 5.0), 1.0, "degenerate later");
            assert_approx(animation_progress(&a, -0.5), 0.0, "degenerate before");
        }
    }

    /// One sample-endpoints row: `(kind, sample at t=0, sample at
    /// t=duration/2, settled sample)`.
    type SampleEndpointsCase = (
        ClipAnimationKind,
        AnimationSample,
        AnimationSample,
        AnimationSample,
    );

    #[test]
    fn sample_animation_endpoints_and_midpoints_per_kind() {
        // alpha / offset_x_px / offset_y_px / scale at t=0, t=duration/2
        // (Linear, so p=0.5), and t=duration (settled) per kind.
        let cases: [SampleEndpointsCase; 5] = [
            (
                ClipAnimationKind::Fade,
                AnimationSample { alpha: 0.0, offset_x_px: 0.0, offset_y_px: 0.0, scale: 1.0 },
                AnimationSample { alpha: 0.5, offset_x_px: 0.0, offset_y_px: 0.0, scale: 1.0 },
                AnimationSample { alpha: 1.0, offset_x_px: 0.0, offset_y_px: 0.0, scale: 1.0 },
            ),
            (
                ClipAnimationKind::SlideLeft,
                AnimationSample { alpha: 1.0, offset_x_px: -1.0, offset_y_px: 0.0, scale: 1.0 },
                AnimationSample { alpha: 1.0, offset_x_px: -0.5, offset_y_px: 0.0, scale: 1.0 },
                AnimationSample { alpha: 1.0, offset_x_px: 0.0, offset_y_px: 0.0, scale: 1.0 },
            ),
            (
                ClipAnimationKind::SlideRight,
                AnimationSample { alpha: 1.0, offset_x_px: 1.0, offset_y_px: 0.0, scale: 1.0 },
                AnimationSample { alpha: 1.0, offset_x_px: 0.5, offset_y_px: 0.0, scale: 1.0 },
                AnimationSample { alpha: 1.0, offset_x_px: 0.0, offset_y_px: 0.0, scale: 1.0 },
            ),
            (
                ClipAnimationKind::ZoomIn,
                AnimationSample { alpha: 0.0, offset_x_px: 0.0, offset_y_px: 0.0, scale: 0.3 },
                AnimationSample { alpha: 0.5, offset_x_px: 0.0, offset_y_px: 0.0, scale: 0.65 },
                AnimationSample { alpha: 1.0, offset_x_px: 0.0, offset_y_px: 0.0, scale: 1.0 },
            ),
            (
                ClipAnimationKind::ZoomOut,
                AnimationSample { alpha: 0.0, offset_x_px: 0.0, offset_y_px: 0.0, scale: 1.8 },
                AnimationSample { alpha: 0.5, offset_x_px: 0.0, offset_y_px: 0.0, scale: 1.4 },
                AnimationSample { alpha: 1.0, offset_x_px: 0.0, offset_y_px: 0.0, scale: 1.0 },
            ),
        ];
        for (kind, at_zero, at_half, at_end) in cases {
            let a = anim(kind, 2.0, AnimationEase::Linear);
            sample_approx(sample_animation(&a, 0.0), at_zero, &format!("{kind:?} t=0"));
            sample_approx(sample_animation(&a, 1.0), at_half, &format!("{kind:?} t=1"));
            sample_approx(sample_animation(&a, 2.0), at_end, &format!("{kind:?} t=2"));
            // Settled state holds past the end; before the entry the
            // start state holds.
            sample_approx(sample_animation(&a, 99.0), at_end, &format!("{kind:?} t=99"));
            sample_approx(sample_animation(&a, -3.0), at_zero, &format!("{kind:?} t=-3"));
        }
        // Easing flows through sampling: EaseIn at raw 0.5 -> p=0.125.
        let eased = anim(ClipAnimationKind::ZoomIn, 2.0, AnimationEase::EaseIn);
        sample_approx(
            sample_animation(&eased, 1.0),
            AnimationSample { alpha: 0.125, offset_x_px: 0.0, offset_y_px: 0.0, scale: 0.3875 },
            "ZoomIn EaseIn midpoint",
        );
    }

    /// One `(kind, canonical web name)` row.
    type AnimationKindNameCase<'a> = (ClipAnimationKind, &'a str);

    /// One `(ease, canonical web name)` row.
    type AnimationEaseNameCase<'a> = (AnimationEase, &'a str);

    #[test]
    fn animation_kind_and_ease_web_names_roundtrip_exactly() {
        let kinds: [AnimationKindNameCase<'_>; 5] = [
            (ClipAnimationKind::Fade, "fade"),
            (ClipAnimationKind::SlideLeft, "slide-left"),
            (ClipAnimationKind::SlideRight, "slide-right"),
            (ClipAnimationKind::ZoomIn, "zoom-in"),
            (ClipAnimationKind::ZoomOut, "zoom-out"),
        ];
        for (kind, name) in kinds {
            assert_eq!(kind.as_str(), name);
            assert_eq!(ClipAnimationKind::from_web_name(name), Some(kind));
        }
        // Other canonical web presets are outside this partial
        // subset, not coerced; matching is exact.
        for name in [
            "none",
            "slide-up",
            "slide-down",
            "rotate",
            "blur",
            "iris-circle",
            "iris-rectangle",
            "iris-diamond",
            "iris-star",
            "",
            "Fade",
            " fade",
            "fade ",
            "zoom",
        ] {
            assert_eq!(ClipAnimationKind::from_web_name(name), None, "{name:?}");
        }

        let eases: [AnimationEaseNameCase<'_>; 4] = [
            (AnimationEase::Linear, "linear"),
            (AnimationEase::EaseIn, "ease-in"),
            (AnimationEase::EaseOut, "ease-out"),
            (AnimationEase::EaseInOut, "ease-in-out"),
        ];
        for (ease, name) in eases {
            assert_eq!(ease.as_str(), name);
            assert_eq!(AnimationEase::from_web_name(name), Some(ease));
        }
        for name in ["ease", "hold", "easeInCubic", "LINEAR", "", " linear"] {
            assert_eq!(AnimationEase::from_web_name(name), None, "{name:?}");
        }
    }

    #[test]
    fn animation_fade_filter_exact_strings() {
        // Entry fade-in only; numbers use the file's trimmed
        // %.4f formatting. Frame size does not affect the output.
        for (duration, expected) in [
            (0.5, "fade=t=in:st=0:d=0.5"),
            (2.0, "fade=t=in:st=0:d=2"),
            (0.25, "fade=t=in:st=0:d=0.25"),
            (1.25, "fade=t=in:st=0:d=1.25"),
        ] {
            for ease in [AnimationEase::Linear, AnimationEase::EaseInOut] {
                let a = anim(ClipAnimationKind::Fade, duration, ease);
                assert_eq!(
                    animation_filter_chain(&a, 1920, 1080).as_deref(),
                    Some(expected),
                    "{duration}s {ease:?}"
                );
                assert_eq!(
                    animation_filter_chain(&a, 640, 480).as_deref(),
                    Some(expected),
                    "{duration}s {ease:?} small frame"
                );
            }
        }
        // Degenerate durations emit no segment.
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let a = anim(ClipAnimationKind::Fade, bad, AnimationEase::Linear);
            assert_eq!(animation_filter_chain(&a, 1920, 1080), None, "duration {bad}");
        }
    }

    #[test]
    fn animation_filter_unsupported_kinds_are_none_never_faked() {
        // Slide/zoom sample purely (see the endpoints test) but
        // have no faithful ffmpeg form in this partial builder:
        // always None, at any size/ease/duration, and never a
        // fabricated zoompan/crop/scale token.
        for kind in [
            ClipAnimationKind::SlideLeft,
            ClipAnimationKind::SlideRight,
            ClipAnimationKind::ZoomIn,
            ClipAnimationKind::ZoomOut,
        ] {
            for ease in [AnimationEase::Linear, AnimationEase::EaseOut] {
                let a = anim(kind, 0.5, ease);
                assert_eq!(animation_filter_chain(&a, 1920, 1080), None, "{kind:?}");
                assert_eq!(animation_filter_chain(&a, 0, 0), None, "{kind:?} zero frame");
            }
        }
    }

    // --- preset search/filter (T1781, AUDIT-EFFECTS-36 §3.6.1) ----------

    #[test]
    fn filter_presets_blank_query_returns_all_in_order_as_static_refs() {
        for query in ["", "   ", "\t \n"] {
            let filtered = filter_effect_presets(query);
            assert_eq!(filtered.len(), EFFECT_PRESETS.len(), "{query:?}");
            assert_eq!(
                filtered.iter().map(|preset| preset.name).collect::<Vec<_>>(),
                preset_names(),
                "{query:?} keeps EFFECT_PRESETS order"
            );
        }
        // The hits are references into the canonical static table
        // itself, not clones.
        let all = filter_effect_presets("");
        for (hit, preset) in all.iter().zip(EFFECT_PRESETS.iter()) {
            assert!(std::ptr::eq(*hit, preset), "{}", preset.name);
        }
    }

    #[test]
    fn filter_presets_is_case_insensitive_trimmed_substring_over_name() {
        let names = |query: &str| {
            filter_effect_presets(query)
                .iter()
                .map(|preset| preset.name)
                .collect::<Vec<_>>()
        };
        for query in ["Vivid", "VIVID", "vivid", "  vIvId\t", "vi"] {
            assert_eq!(names(query), vec!["Vivid"], "{query:?}");
        }
        assert_eq!(names("BLUR"), vec!["Soft Blur"]);
        assert_eq!(names("  mood"), vec!["Dark Moody"]);
        assert_eq!(names("NEUTRAL"), vec!["Neutral"]);
    }

    #[test]
    fn filter_presets_matches_description_case_insensitively() {
        let names = |query: &str| {
            filter_effect_presets(query)
                .iter()
                .map(|preset| preset.name)
                .collect::<Vec<_>>()
        };
        // Description-only hits: no built-in name contains these
        // needles ("Bright" does not contain "brighter").
        assert_eq!(names("gaussian"), vec!["Soft Blur"]);
        assert_eq!(names("GAUSSIAN"), vec!["Soft Blur"]);
        assert_eq!(names("brighter"), vec!["Bright"]);
        assert_eq!(names("washed-out"), vec!["Faded"]);
        // A description word shared by several presets, in order.
        assert_eq!(names("saturation"), vec!["Vivid", "Muted", "Mono"]);
        assert_eq!(names("SATURATION"), vec!["Vivid", "Muted", "Mono"]);
    }

    #[test]
    fn filter_presets_no_match_is_empty() {
        for query in ["zzzz-nope", "warm", "vivid!"] {
            assert!(
                filter_effect_presets(query).is_empty(),
                "{query:?} must not match"
            );
        }
    }

    #[test]
    fn search_user_presets_blank_query_returns_all_indices() {
        let presets = vec![
            user_preset("Morning Look", EffectState::default()),
            user_preset("vivid clone", state(25.0, 0.0, 0.0, 0.0)),
            user_preset("Soft Focus", EffectState::default()),
            user_preset("LOOKOUT", EffectState::default()),
        ];
        for query in ["", "   ", "\t \n"] {
            assert_eq!(
                search_effect_presets(&presets, query),
                vec![0, 1, 2, 3],
                "{query:?}"
            );
        }
        // Any query on an empty slice is empty, blank included.
        assert_eq!(search_effect_presets(&[], ""), Vec::<usize>::new());
        assert_eq!(search_effect_presets(&[], "look"), Vec::<usize>::new());
    }

    #[test]
    fn search_user_presets_is_case_insensitive_trimmed_substring_over_name() {
        let presets = vec![
            user_preset("Morning Look", EffectState::default()),
            user_preset("vivid clone", state(25.0, 0.0, 0.0, 0.0)),
            user_preset("Soft Focus", EffectState::default()),
            user_preset("LOOKOUT", EffectState::default()),
        ];
        // Case-insensitive (both sides), trimmed, order preserved.
        assert_eq!(search_effect_presets(&presets, "LOOK"), vec![0, 3]);
        assert_eq!(search_effect_presets(&presets, "  look  "), vec![0, 3]);
        assert_eq!(search_effect_presets(&presets, "VIVID"), vec![1]);
        assert_eq!(search_effect_presets(&presets, "soft"), vec![2]);
        assert_eq!(search_effect_presets(&presets, "  FOCUS\t"), vec![2]);
        // Name-only: a user preset has no description/category
        // text, and its numeric state is not stringified into the
        // search — "25" is `vivid clone`'s brightness, not a name.
        assert_eq!(
            search_effect_presets(&presets, "25"),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn search_user_presets_no_match_is_empty() {
        let presets = vec![
            user_preset("Alpha", EffectState::default()),
            user_preset("Beta", EffectState::default()),
        ];
        for query in ["zzzz-nope", "warm", "Alpha!"] {
            assert!(
                search_effect_presets(&presets, query).is_empty(),
                "{query:?} must not match"
            );
        }
    }

    // --- chroma-key dedupe (T2720, Option B) -------------------------------

    fn chroma_key_fx(enabled: bool) -> crate::model::Effect {
        model_fx(
            "chromaKey",
            vec![
                (
                    "keyColor",
                    serde_json::json!({"r": 0.1, "g": 0.9, "b": 0.2}),
                ),
                ("tolerance", serde_json::json!(0.3)),
                ("edgeSoftness", serde_json::json!(0.1)),
                ("spillSuppression", serde_json::json!(0.4)),
            ],
            enabled,
        )
    }

    fn typed_chroma_settings(enabled: bool) -> crate::model::ChromaKeySettings {
        crate::model::ChromaKeySettings {
            enabled,
            key_color: crate::model::Rgb {
                r: 0.0,
                g: 1.0,
                b: 0.0,
                extra: std::collections::BTreeMap::new(),
            },
            tolerance: 0.3,
            edge_softness: 0.1,
            spill_suppression: 0.0,
            extra: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn chroma_key_kind_is_none_and_global_chain_never_emits_a_key() {
        // T2720 Option B: "chromaKey" is a real web kind with
        // parseable params, but this module deliberately does not
        // seed it (module docs) — export's per-clip spec segment
        // and preview's pane field are the sole renderers, so the
        // global chain (appended after `scale=`, across clips)
        // must never carry a key. Enabled state is irrelevant.
        for enabled in [true, false] {
            assert_eq!(
                effect_state_from_model(&chroma_key_fx(enabled)),
                None,
                "enabled={enabled}"
            );
        }
        // Mixed slice: only the brightness state survives, and the
        // chain is exactly its eq segment — no key tokens.
        let effects = vec![
            chroma_key_fx(true),
            model_fx("brightness", vec![("value", serde_json::json!(20))], true),
        ];
        let states = effect_states_from_model(&effects);
        assert_eq!(states, vec![state(20.0, 0.0, 0.0, 0.0)]);
        let chain = ffmpeg_filter_chain(&states).expect("brightness segment");
        assert_eq!(chain, "eq=brightness=0.2");
        for token in ["colorkey=", "despill=", "chromakey"] {
            assert!(!chain.contains(token), "{token} in {chain}");
        }
        // A chroma-only slice contributes nothing, is invisible to
        // the chain predicates, and fingerprints like no effects.
        let chroma_only = effect_states_from_model(&[chroma_key_fx(true)]);
        assert!(chroma_only.is_empty());
        assert_eq!(ffmpeg_filter_chain(&chroma_only), None);
        assert_eq!(effects_fingerprint(&chroma_only), effects_fingerprint(&[]));
        assert!(!has_visible_effects(&chroma_only));
        assert!(!effect_chain_is_active_for(&chroma_only));
    }

    #[test]
    fn for_clip_chroma_precedence_is_not_seeded_into_effect_state() {
        // T2720: effect-over-typed precedence for the key itself
        // (first "chromaKey" effect wins, a disabled effect
        // shadows typed settings) is resolved by inspector
        // green-screen seeding and export extractor synthesis,
        // NOT here. This panel seed therefore reads neither
        // spelling: chroma-only clips (effect-only, typed-only)
        // seed `None`, and a mixed clip seeds only its eq/blur
        // fields regardless of the key's enabled state.
        let mut typed_only = clip_with_effects("clip-typed", vec![]);
        typed_only.chroma_key = Some(typed_chroma_settings(true));
        let mut both = clip_with_effects(
            "clip-both",
            vec![
                chroma_key_fx(true),
                model_fx("brightness", vec![("value", serde_json::json!(10))], true),
            ],
        );
        both.chroma_key = Some(typed_chroma_settings(true));
        let disabled_key = clip_with_effects(
            "clip-disabled-key",
            vec![
                chroma_key_fx(false),
                model_fx("blur", vec![("radius", serde_json::json!(2))], true),
            ],
        );
        let file = project_with_tracks(vec![track_with_clips(
            "track-1",
            vec![
                clip_with_effects("clip-effect-only", vec![chroma_key_fx(true)]),
                typed_only,
                both,
                disabled_key,
            ],
        )]);
        assert_eq!(effect_state_for_clip(&file, "clip-effect-only"), None);
        assert_eq!(effect_state_for_clip(&file, "clip-typed"), None);
        assert_eq!(
            effect_state_for_clip(&file, "clip-both"),
            Some(state(10.0, 0.0, 0.0, 0.0))
        );
        assert_eq!(
            effect_state_for_clip(&file, "clip-disabled-key"),
            Some(state(0.0, 0.0, 0.0, 2.0))
        );
    }

    #[test]
    fn model_effects_from_state_never_emits_chroma_key() {
        // T2720: write-back through this conversion can never
        // (re)create a "chromaKey" effect — the state carries no
        // chroma, so a stored chromaKey entry is dropped on this
        // hop (documented unrepresentable-kinds loss; chroma
        // persists via the typed field / inspector apply seam).
        let effects = model_effects_from_state(&[state(20.0, 10.0, -30.0, 3.0)]);
        assert_eq!(effects.len(), 4);
        assert!(
            effects.iter().all(|e| e.effect_type != "chromaKey"),
            "{effects:?}"
        );
        // And a round trip starting from a stored chromaKey entry
        // comes back chroma-less, with the sibling field intact.
        let originals = vec![
            chroma_key_fx(true),
            model_fx("contrast", vec![("value", serde_json::json!(1.25))], true),
        ];
        let seeded = effect_states_from_model(&originals);
        let back = model_effects_from_state(&seeded);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].effect_type, "contrast");
    }

    #[test]
    fn render_effects_panel_smoke_headless_no_chroma_sanitizes() {
        // Headless egui harness (the `timeline_ops`/`color`
        // render-smoke pattern): the panel renders without input
        // or panic, carries no chroma subsection (T2720 Option B —
        // the inspector green-screen section owns that surface),
        // an in-range state is unchanged by a no-input render, and
        // a dirty state comes back sanitized.
        let ctx = egui::Context::default();
        let mut clean = state(10.0, 20.0, -30.0, 4.0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_effects_panel(ui, &mut clean);
            });
        });
        assert_eq!(clean, state(10.0, 20.0, -30.0, 4.0));

        let mut dirty = state(999.0, -999.0, f32::NAN, 999.0);
        dirty.enabled = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_effects_panel(ui, &mut dirty);
            });
        });
        assert_eq!(dirty.brightness, MAX_ADJUSTMENT);
        assert_eq!(dirty.contrast, MIN_ADJUSTMENT);
        assert_eq!(dirty.saturation, 0.0, "non-finite saturates to neutral");
        assert_eq!(dirty.blur_px, MAX_BLUR_PX);
        assert!(!dirty.enabled, "render never flips the master switch");

        let mut default = EffectState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_effects_panel(ui, &mut default);
            });
        });
        assert_eq!(default, EffectState::default());
    }
}
