//! Color grading panel (T558): built-in look presets as a button grid
//! that applies a preset to an [`crate::effects::EffectState`].
//!
//! Source of truth (web / core): `FILTER_PRESETS` and
//! `FILTER_CATEGORIES` in `packages/core/src/video/filter-presets.ts` —
//! the five categories (`cinematic`, `vintage`, `mood`, `color`,
//! `stylized`) and all 30 presets, grouped by category in
//! [`LOOK_PRESETS`] (web order within each category; the web list
//! interleaves later additions), with their web ids, names and
//! descriptions kept verbatim.
//! (`packages/core/src/color/looks.ts` is the separate saved-user-looks
//! library; the built-in looks shipped with the editor are the filter
//! presets above.)
//!
//! Mapping to [`EffectState`] slider units (see `effects.rs`): a web
//! preset's `brightness`/`contrast`/`saturation` effect values are the
//! ffmpeg `eq` values, converted once, at authoring time, into the
//! centred `-100..=100` slider units:
//!
//! | web `eq` value                    | `EffectState` field |
//! |-----------------------------------|---------------------|
//! | `brightness` (`0` neutral)        | `brightness = value * 100` |
//! | `contrast` (`1` neutral)          | `contrast = (value - 1) * 100` |
//! | `saturation` (`1` neutral, `0` greyscale) | `saturation = (value - 1) * 100` |
//! | `blur` effect `radius`            | `blur_px = radius` (the `gblur` sigma) |
//!
//! Web preset effects with no `EffectState` field — `vignette`, `grain`,
//! `sharpen` and `hue` — are dropped: applying a preset sets exactly the
//! `eq`/`gblur` subset above (the rest is future work alongside fields
//! for them in `effects.rs`). A web effect that is absent means the
//! neutral value (`0` brightness / blur, `1` contrast / saturation).
//!
//! Applying a preset replaces the state's adjustments wholesale (it does
//! not merge into them) and enables the state, so a preset clicked while
//! the effects panel is toggled off still takes effect.
//!
//! Wire-up in the app crate: hold an `EffectState` field and, inside any
//! panel/window, call [`render_color_panel`] (e.g. next to
//! `effects::render_effects_panel`):
//!
//! ```ignore
//! egui::SidePanel::right("color_panel").show(ctx, |ui| {
//!     color::render_color_panel(ui, &mut self.effects);
//! });
//! ```
//!
//! The pure form for non-UI callers is [`apply_preset`] /
//! [`apply_preset_by_id`] (or [`LookPreset::to_effect_state`]).

use egui::{Grid, Ui};

use crate::effects::EffectState;

/// Grid buttons per row in [`render_color_panel`].
pub const PRESETS_PER_ROW: usize = 3;

/// One look category, mirroring `FILTER_CATEGORIES` in
/// `packages/core/src/video/filter-presets.ts` exactly: ids are the
/// lowercase wire strings (`"cinematic"`, ...), labels are the display
/// names (`"Cinematic"`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LookCategory {
    Cinematic,
    Vintage,
    Mood,
    Color,
    Stylized,
}

/// Every category, in core `FILTER_CATEGORIES` order.
pub const LOOK_CATEGORIES: [LookCategory; 5] = [
    LookCategory::Cinematic,
    LookCategory::Vintage,
    LookCategory::Mood,
    LookCategory::Color,
    LookCategory::Stylized,
];

impl LookCategory {
    /// Every category, in core `FILTER_CATEGORIES` order (same list as
    /// [`LOOK_CATEGORIES`], for `LookCategory::ALL` call sites).
    pub const ALL: &'static [LookCategory; 5] = &LOOK_CATEGORIES;

    /// The exact core category id, e.g. `"cinematic"`, `"stylized"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cinematic => "cinematic",
            Self::Vintage => "vintage",
            Self::Mood => "mood",
            Self::Color => "color",
            Self::Stylized => "stylized",
        }
    }

    /// Alias for [`Self::as_str`]: the core category id.
    pub fn wire_str(self) -> &'static str {
        self.as_str()
    }

    /// Display label, e.g. `"Cinematic"`, `"Stylized"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Cinematic => "Cinematic",
            Self::Vintage => "Vintage",
            Self::Mood => "Mood",
            Self::Color => "Color",
            Self::Stylized => "Stylized",
        }
    }

    /// Parse a core category id back into a category (exact,
    /// case-sensitive; e.g. `"Cinematic"` is `None`).
    pub fn from_wire_str(wire: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|category| category.as_str() == wire)
    }
}

impl std::fmt::Display for LookCategory {
    /// Formats as the display label, like [`LookCategory::label`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl std::str::FromStr for LookCategory {
    type Err = ();

    /// Parses a core category id; see [`LookCategory::from_wire_str`].
    fn from_str(wire: &str) -> Result<Self, ()> {
        Self::from_wire_str(wire).ok_or(())
    }
}

/// One built-in look preset: the `eq`/`gblur`-expressible slice of a web
/// `FILTER_PRESETS` entry (see the module mapping table), stored
/// directly in [`EffectState`] slider units (`brightness`/`contrast`/
/// `saturation` in `-100..=100`, `blur_px` in `0..=100`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LookPreset {
    /// Web preset id, e.g. `"cinematic-teal-orange"`.
    pub id: &'static str,
    /// Display name, e.g. `"Teal & Orange"`.
    pub name: &'static str,
    /// Category the preset belongs to.
    pub category: LookCategory,
    /// Web description, e.g. `"Classic Hollywood color grade"`.
    pub description: &'static str,
    /// Brightness slider value, `-100..=100` (`0` neutral) — the web
    /// `eq` brightness multiplied by 100.
    pub brightness: f32,
    /// Contrast slider value, `-100..=100` (`0` neutral) — the web
    /// `eq` contrast with `1` subtracted, times 100.
    pub contrast: f32,
    /// Saturation slider value, `-100..=100` (`0` neutral, `-100`
    /// greyscale) — the web `eq` saturation with `1` subtracted, times
    /// 100.
    pub saturation: f32,
    /// Gaussian blur radius in px, `0..=100` (`0` neutral) — the web
    /// blur radius, used 1:1 as the ffmpeg `gblur` sigma.
    pub blur_px: f32,
}

impl LookPreset {
    /// The preset as an enabled [`EffectState`] (sanitized copy).
    pub fn to_effect_state(&self) -> EffectState {
        let mut state = EffectState {
            brightness: self.brightness,
            contrast: self.contrast,
            saturation: self.saturation,
            blur_px: self.blur_px,
            enabled: true,
        };
        state.sanitize();
        state
    }

    /// Alias for [`Self::to_effect_state`].
    pub fn effect_state(&self) -> EffectState {
        self.to_effect_state()
    }

    /// Category display label, e.g. `"Cinematic"`.
    pub fn category_label(&self) -> &'static str {
        self.category.label()
    }

    /// Apply this preset to `state` in place: replaces every adjustment
    /// with the preset's values (no merging — a preset with no blur
    /// clears a previously applied blur), enables the state, and
    /// sanitizes. Pure preset data in, mutated state out; no rendering.
    pub fn apply_to(&self, state: &mut EffectState) {
        *state = self.to_effect_state();
    }

    /// Whether `state` currently holds exactly this preset's grade:
    /// enabled, with matching (sanitized) adjustments. Used to
    /// highlight the preset's button in [`render_color_panel`].
    pub fn matches_state(&self, state: &EffectState) -> bool {
        if !state.enabled {
            return false;
        }
        let mut clean = state.clone();
        clean.sanitize();
        clean.brightness == self.brightness
            && clean.contrast == self.contrast
            && clean.saturation == self.saturation
            && clean.blur_px == self.blur_px
    }
}

/// The built-in look presets: all 30 `FILTER_PRESETS` entries from
/// `packages/core/src/video/filter-presets.ts`, grouped by category
/// (web order within each category), mapped to `EffectState` slider
/// units (web `vignette`/`grain`/`sharpen`/`hue` effects dropped — see
/// the module docs).
pub const LOOK_PRESETS: &[LookPreset] = &[
    // --- cinematic -------------------------------------------------------
    LookPreset {
        id: "cinematic-teal-orange",
        name: "Teal & Orange",
        category: LookCategory::Cinematic,
        description: "Classic Hollywood color grade",
        // eq: contrast=1.15, saturation=1.1 (vignette dropped)
        brightness: 0.0,
        contrast: 15.0,
        saturation: 10.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "cinematic-noir",
        name: "Film Noir",
        category: LookCategory::Cinematic,
        description: "High contrast black & white",
        // eq: saturation=0, contrast=1.4, brightness=-0.05 (vignette/grain dropped)
        brightness: -5.0,
        contrast: 40.0,
        saturation: -100.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "cinematic-blockbuster",
        name: "Blockbuster",
        category: LookCategory::Cinematic,
        description: "Bold, punchy Hollywood look",
        // eq: contrast=1.2, saturation=1.15, brightness=0.05 (sharpen dropped)
        brightness: 5.0,
        contrast: 20.0,
        saturation: 15.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "cinematic-bleach-bypass",
        name: "Bleach Bypass",
        category: LookCategory::Cinematic,
        description: "Gritty, desaturated high contrast",
        // eq: saturation=0.45, contrast=1.35 (sharpen/vignette dropped)
        brightness: 0.0,
        contrast: 35.0,
        saturation: -55.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "cinematic-day-for-night",
        name: "Day for Night",
        category: LookCategory::Cinematic,
        description: "Cool moonlit night look",
        // eq: brightness=-0.18, contrast=1.2, saturation=0.7 (hue/vignette dropped)
        brightness: -18.0,
        contrast: 20.0,
        saturation: -30.0,
        blur_px: 0.0,
    },
    // --- vintage ---------------------------------------------------------
    LookPreset {
        id: "vintage-70s",
        name: "70s Retro",
        category: LookCategory::Vintage,
        description: "Warm, faded 1970s aesthetic",
        // eq: saturation=0.85, contrast=0.9, brightness=0.05 (grain dropped)
        brightness: 5.0,
        contrast: -10.0,
        saturation: -15.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "vintage-polaroid",
        name: "Polaroid",
        category: LookCategory::Vintage,
        description: "Classic instant photo look",
        // eq: contrast=1.1, saturation=0.9 (vignette dropped)
        brightness: 0.0,
        contrast: 10.0,
        saturation: -10.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "vintage-vhs",
        name: "VHS",
        category: LookCategory::Vintage,
        description: "Nostalgic VHS tape effect",
        // eq: saturation=0.8, contrast=1.15; gblur sigma=0.5 (grain dropped)
        brightness: 0.0,
        contrast: 15.0,
        saturation: -20.0,
        blur_px: 0.5,
    },
    LookPreset {
        id: "vintage-sepia",
        name: "Sepia",
        category: LookCategory::Vintage,
        description: "Classic sepia tone",
        // eq: saturation=0.3, contrast=1.05, brightness=0.1
        brightness: 10.0,
        contrast: 5.0,
        saturation: -70.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "vintage-faded-film",
        name: "Faded Film",
        category: LookCategory::Vintage,
        description: "Washed-out lifted blacks",
        // eq: contrast=0.82, saturation=0.8, brightness=0.08 (grain/vignette dropped)
        brightness: 8.0,
        contrast: -18.0,
        saturation: -20.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "vintage-super8",
        name: "Super 8",
        category: LookCategory::Vintage,
        description: "Warm grainy home-movie feel",
        // eq: saturation=1.1, contrast=1.08 (hue/grain/vignette dropped)
        brightness: 0.0,
        contrast: 8.0,
        saturation: 10.0,
        blur_px: 0.0,
    },
    // --- mood ------------------------------------------------------------
    LookPreset {
        id: "mood-dreamy",
        name: "Dreamy",
        category: LookCategory::Mood,
        description: "Soft, ethereal atmosphere",
        // eq: brightness=0.1, saturation=0.85, contrast=0.9; gblur sigma=1
        brightness: 10.0,
        contrast: -10.0,
        saturation: -15.0,
        blur_px: 1.0,
    },
    LookPreset {
        id: "mood-moody",
        name: "Moody",
        category: LookCategory::Mood,
        description: "Dark, atmospheric feel",
        // eq: brightness=-0.15, contrast=1.25, saturation=0.75 (vignette dropped)
        brightness: -15.0,
        contrast: 25.0,
        saturation: -25.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "mood-golden-hour",
        name: "Golden Hour",
        category: LookCategory::Mood,
        description: "Warm sunset lighting",
        // eq: brightness=0.1, saturation=1.2, contrast=1.05
        brightness: 10.0,
        contrast: 5.0,
        saturation: 20.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "mood-cold",
        name: "Cold Blue",
        category: LookCategory::Mood,
        description: "Cool, icy atmosphere",
        // eq: saturation=0.9, brightness=0.05, contrast=1.1
        brightness: 5.0,
        contrast: 10.0,
        saturation: -10.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "mood-sunset",
        name: "Sunset",
        category: LookCategory::Mood,
        description: "Warm golden glow",
        // eq: saturation=1.2, brightness=0.06, contrast=1.08 (hue/vignette dropped)
        brightness: 6.0,
        contrast: 8.0,
        saturation: 20.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "mood-winter-chill",
        name: "Winter Chill",
        category: LookCategory::Mood,
        description: "Cold, crisp blue tone",
        // eq: saturation=0.78, brightness=0.1, contrast=1.1 (hue dropped)
        brightness: 10.0,
        contrast: 10.0,
        saturation: -22.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "mood-dramatic",
        name: "Dramatic",
        category: LookCategory::Mood,
        description: "Moody high-contrast with vignette",
        // eq: contrast=1.3, saturation=0.85, brightness=-0.06 (vignette dropped)
        brightness: -6.0,
        contrast: 30.0,
        saturation: -15.0,
        blur_px: 0.0,
    },
    // --- color -----------------------------------------------------------
    LookPreset {
        id: "color-vibrant",
        name: "Vibrant",
        category: LookCategory::Color,
        description: "Punchy, saturated colors",
        // eq: saturation=1.4, contrast=1.15, brightness=0.05
        brightness: 5.0,
        contrast: 15.0,
        saturation: 40.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "color-muted",
        name: "Muted",
        category: LookCategory::Color,
        description: "Soft, desaturated palette",
        // eq: saturation=0.6, contrast=0.95, brightness=0.05
        brightness: 5.0,
        contrast: -5.0,
        saturation: -40.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "color-bw-classic",
        name: "B&W Classic",
        category: LookCategory::Color,
        description: "Timeless black & white",
        // eq: saturation=0, contrast=1.1
        brightness: 0.0,
        contrast: 10.0,
        saturation: -100.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "color-bw-high-contrast",
        name: "B&W High Contrast",
        category: LookCategory::Color,
        description: "Dramatic black & white",
        // eq: saturation=0, contrast=1.5, brightness=-0.05
        brightness: -5.0,
        contrast: 50.0,
        saturation: -100.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "color-pop",
        name: "Pop",
        category: LookCategory::Color,
        description: "Vivid, punchy colors",
        // eq: saturation=1.45, contrast=1.18 (sharpen dropped)
        brightness: 0.0,
        contrast: 18.0,
        saturation: 45.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "color-pastel",
        name: "Pastel",
        category: LookCategory::Color,
        description: "Soft, airy low-contrast tones",
        // eq: contrast=0.82, saturation=0.82, brightness=0.14
        brightness: 14.0,
        contrast: -18.0,
        saturation: -18.0,
        blur_px: 0.0,
    },
    // --- stylized --------------------------------------------------------
    LookPreset {
        id: "stylized-cyberpunk",
        name: "Cyberpunk",
        category: LookCategory::Stylized,
        description: "Neon-lit futuristic look",
        // eq: saturation=1.3, contrast=1.3 (vignette dropped)
        brightness: 0.0,
        contrast: 30.0,
        saturation: 30.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "stylized-comic",
        name: "Comic Book",
        category: LookCategory::Stylized,
        description: "Bold, graphic novel style",
        // eq: contrast=1.5, saturation=1.4 (sharpen dropped)
        brightness: 0.0,
        contrast: 50.0,
        saturation: 40.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "stylized-soft-glow",
        name: "Soft Glow",
        category: LookCategory::Stylized,
        description: "Romantic soft focus effect",
        // eq: brightness=0.15, contrast=0.85, saturation=0.9; gblur sigma=1.5
        brightness: 15.0,
        contrast: -15.0,
        saturation: -10.0,
        blur_px: 1.5,
    },
    LookPreset {
        id: "stylized-dreamscape",
        name: "Dreamscape",
        category: LookCategory::Stylized,
        description: "Hazy, glowing dream look",
        // eq: brightness=0.18, saturation=1.15, contrast=0.9; gblur sigma=2.5
        brightness: 18.0,
        contrast: -10.0,
        saturation: 15.0,
        blur_px: 2.5,
    },
    LookPreset {
        id: "stylized-hdr",
        name: "Crisp HDR",
        category: LookCategory::Stylized,
        description: "Hyper-detailed punchy clarity",
        // eq: contrast=1.25, saturation=1.2 (sharpen dropped)
        brightness: 0.0,
        contrast: 25.0,
        saturation: 20.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "stylized-matrix",
        name: "Matrix",
        category: LookCategory::Stylized,
        description: "Green-tinted digital dystopia",
        // eq: saturation=1.1, contrast=1.2, brightness=-0.05 (hue dropped)
        brightness: -5.0,
        contrast: 20.0,
        saturation: 10.0,
        blur_px: 0.0,
    },
];

/// Number of built-in look presets ([`LOOK_PRESETS`] length).
pub const PRESET_COUNT: usize = LOOK_PRESETS.len();

/// The built-in preset with `id`, if any (exact, case-sensitive).
pub fn preset_by_id(id: &str) -> Option<&'static LookPreset> {
    LOOK_PRESETS.iter().find(|preset| preset.id == id)
}

/// Alias for [`preset_by_id`].
pub fn look_preset_by_id(id: &str) -> Option<&'static LookPreset> {
    preset_by_id(id)
}

/// Presets in `category`, in [`LOOK_PRESETS`] (web) order.
pub fn presets_by_category(category: LookCategory) -> Vec<&'static LookPreset> {
    LOOK_PRESETS
        .iter()
        .filter(|preset| preset.category == category)
        .collect()
}

/// How many built-in presets `category` selects, counted from the data.
pub fn count_for_category(category: LookCategory) -> usize {
    LOOK_PRESETS
        .iter()
        .filter(|preset| preset.category == category)
        .count()
}

/// Apply `preset` to `state` in place (see [`LookPreset::apply_to`]):
/// replaces every adjustment with the preset's, enables the state, and
/// sanitizes. Pure: no rendering or export wiring.
pub fn apply_preset(state: &mut EffectState, preset: &LookPreset) {
    preset.apply_to(state);
}

/// Apply the built-in preset with `id` to `state` in place. Returns
/// `true` when the id matched a preset; an unknown id leaves `state`
/// untouched and returns `false`.
pub fn apply_preset_by_id(state: &mut EffectState, id: &str) -> bool {
    match preset_by_id(id) {
        Some(preset) => {
            apply_preset(state, preset);
            true
        }
        None => false,
    }
}

/// Render the color grading panel into `ui`: one labelled grid of preset
/// buttons per category (3 per row, the active preset highlighted, its
/// web description as the hover text). Clicking a button applies that
/// preset to `state` in place (see [`LookPreset::apply_to`]); nothing
/// else is wired up here.
pub fn render_color_panel(ui: &mut Ui, state: &mut EffectState) {
    ui.heading("Color Grading");
    ui.separator();

    // The currently applied preset (for button highlighting), resolved
    // before the grids so no borrow of `state` is held across them.
    let active_id: Option<&'static str> = LOOK_PRESETS
        .iter()
        .find(|preset| preset.matches_state(state))
        .map(|preset| preset.id);

    let mut clicked: Option<&'static LookPreset> = None;
    for category in LookCategory::ALL.iter().copied() {
        let presets = presets_by_category(category);
        ui.label(format!(
            "{} ({})",
            category.label(),
            count_for_category(category)
        ));
        let grid_id = match category {
            LookCategory::Cinematic => "look_presets_cinematic",
            LookCategory::Vintage => "look_presets_vintage",
            LookCategory::Mood => "look_presets_mood",
            LookCategory::Color => "look_presets_color",
            LookCategory::Stylized => "look_presets_stylized",
        };
        Grid::new(grid_id)
            .num_columns(PRESETS_PER_ROW)
            .spacing([6.0, 6.0])
            .show(ui, |ui| {
                for (index, preset) in presets.iter().enumerate() {
                    if ui
                        .selectable_label(active_id == Some(preset.id), preset.name)
                        .on_hover_text(preset.description)
                        .clicked()
                        && clicked.is_none()
                    {
                        clicked = Some(preset);
                    }
                    if (index + 1) % PRESETS_PER_ROW == 0 {
                        ui.end_row();
                    }
                }
            });
        ui.add_space(4.0);
    }

    if let Some(preset) = clicked {
        apply_preset(state, preset);
    }
}

/// Alias for [`render_color_panel`].
pub fn render_look_presets_panel(ui: &mut Ui, state: &mut EffectState) {
    render_color_panel(ui, state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects;

    fn preset(id: &str) -> &'static LookPreset {
        preset_by_id(id).expect("built-in look preset id")
    }

    fn dirty_state() -> EffectState {
        EffectState {
            brightness: 77.0,
            contrast: -66.0,
            saturation: 55.0,
            blur_px: 44.0,
            enabled: false,
        }
    }

    // --- preset list: count / names / categories -------------------------

    #[test]
    fn preset_list_matches_web_filter_presets_count_names_and_order() {
        // (id, name, category) from FILTER_PRESETS in
        // packages/core/src/video/filter-presets.ts, grouped by
        // category (web order within each category).
        let expected: [(&str, &str, LookCategory); 30] = [
            ("cinematic-teal-orange", "Teal & Orange", LookCategory::Cinematic),
            ("cinematic-noir", "Film Noir", LookCategory::Cinematic),
            ("cinematic-blockbuster", "Blockbuster", LookCategory::Cinematic),
            ("cinematic-bleach-bypass", "Bleach Bypass", LookCategory::Cinematic),
            ("cinematic-day-for-night", "Day for Night", LookCategory::Cinematic),
            ("vintage-70s", "70s Retro", LookCategory::Vintage),
            ("vintage-polaroid", "Polaroid", LookCategory::Vintage),
            ("vintage-vhs", "VHS", LookCategory::Vintage),
            ("vintage-sepia", "Sepia", LookCategory::Vintage),
            ("vintage-faded-film", "Faded Film", LookCategory::Vintage),
            ("vintage-super8", "Super 8", LookCategory::Vintage),
            ("mood-dreamy", "Dreamy", LookCategory::Mood),
            ("mood-moody", "Moody", LookCategory::Mood),
            ("mood-golden-hour", "Golden Hour", LookCategory::Mood),
            ("mood-cold", "Cold Blue", LookCategory::Mood),
            ("mood-sunset", "Sunset", LookCategory::Mood),
            ("mood-winter-chill", "Winter Chill", LookCategory::Mood),
            ("mood-dramatic", "Dramatic", LookCategory::Mood),
            ("color-vibrant", "Vibrant", LookCategory::Color),
            ("color-muted", "Muted", LookCategory::Color),
            ("color-bw-classic", "B&W Classic", LookCategory::Color),
            ("color-bw-high-contrast", "B&W High Contrast", LookCategory::Color),
            ("color-pop", "Pop", LookCategory::Color),
            ("color-pastel", "Pastel", LookCategory::Color),
            ("stylized-cyberpunk", "Cyberpunk", LookCategory::Stylized),
            ("stylized-comic", "Comic Book", LookCategory::Stylized),
            ("stylized-soft-glow", "Soft Glow", LookCategory::Stylized),
            ("stylized-dreamscape", "Dreamscape", LookCategory::Stylized),
            ("stylized-hdr", "Crisp HDR", LookCategory::Stylized),
            ("stylized-matrix", "Matrix", LookCategory::Stylized),
        ];
        assert_eq!(LOOK_PRESETS.len(), 30);
        assert_eq!(PRESET_COUNT, 30);
        assert_eq!(LOOK_PRESETS.len(), expected.len());
        for (actual, &(id, name, category)) in LOOK_PRESETS.iter().zip(expected.iter()) {
            assert_eq!(actual.id, id);
            assert_eq!(actual.name, name, "{id}");
            assert_eq!(actual.category, category, "{id}");
            assert!(!actual.description.is_empty(), "{id}");
            assert_eq!(preset_by_id(id), Some(actual), "{id}");
            assert_eq!(look_preset_by_id(id), Some(actual), "{id}");
        }
    }

    #[test]
    fn categories_match_web_filter_categories() {
        // FILTER_CATEGORIES in filter-presets.ts, in order.
        assert_eq!(LookCategory::ALL.len(), 5);
        let ids: Vec<&str> = LookCategory::ALL.iter().map(|c| c.as_str()).collect();
        assert_eq!(ids, ["cinematic", "vintage", "mood", "color", "stylized"]);
        let labels: Vec<&str> = LookCategory::ALL.iter().map(|c| c.label()).collect();
        assert_eq!(labels, ["Cinematic", "Vintage", "Mood", "Color", "Stylized"]);
        for category in LookCategory::ALL.iter().copied() {
            assert_eq!(category.wire_str(), category.as_str());
            assert_eq!(LookCategory::from_wire_str(category.as_str()), Some(category));
            assert_eq!(category.to_string(), category.label());
            assert_eq!(category.as_str().parse::<LookCategory>(), Ok(category));
        }
        // Case-sensitive, core spellings only.
        assert_eq!(LookCategory::from_wire_str("Cinematic"), None);
        assert_eq!(LookCategory::from_wire_str(""), None);
        assert_eq!(LookCategory::from_wire_str("noir"), None);
        assert_eq!("Cinematic".parse::<LookCategory>(), Err(()));
    }

    #[test]
    fn category_counts_cover_every_preset_once() {
        assert_eq!(count_for_category(LookCategory::Cinematic), 5);
        assert_eq!(count_for_category(LookCategory::Vintage), 6);
        assert_eq!(count_for_category(LookCategory::Mood), 7);
        assert_eq!(count_for_category(LookCategory::Color), 6);
        assert_eq!(count_for_category(LookCategory::Stylized), 6);
        let sum: usize = LookCategory::ALL
            .iter()
            .map(|category| count_for_category(*category))
            .sum();
        assert_eq!(sum, LOOK_PRESETS.len());

        // The per-category filters partition the list, order preserved.
        let mut seen: Vec<&'static str> = Vec::new();
        for category in LookCategory::ALL.iter().copied() {
            let presets = presets_by_category(category);
            assert_eq!(presets.len(), count_for_category(category), "{category:?}");
            for item in presets {
                assert_eq!(item.category, category);
                assert!(!seen.contains(&item.id), "duplicate {}", item.id);
                seen.push(item.id);
            }
        }
        assert_eq!(seen.len(), LOOK_PRESETS.len());
        let names: Vec<&str> = presets_by_category(LookCategory::Cinematic)
            .iter()
            .map(|preset| preset.name)
            .collect();
        assert_eq!(
            names,
            ["Teal & Orange", "Film Noir", "Blockbuster", "Bleach Bypass", "Day for Night"]
        );
    }

    #[test]
    fn ids_and_names_are_unique() {
        for (index, item) in LOOK_PRESETS.iter().enumerate() {
            for other in &LOOK_PRESETS[index + 1..] {
                assert_ne!(item.id, other.id);
                assert_ne!(item.name, other.name);
            }
        }
        assert_eq!(preset_by_id(""), None);
        assert_eq!(preset_by_id("teal-orange"), None);
        assert_eq!(preset_by_id("Teal & Orange"), None);
    }

    #[test]
    fn preset_values_are_in_effects_ranges() {
        for item in LOOK_PRESETS {
            for value in [item.brightness, item.contrast, item.saturation] {
                assert!(
                    (effects::MIN_ADJUSTMENT..=effects::MAX_ADJUSTMENT).contains(&value),
                    "{}: {value}",
                    item.id
                );
            }
            assert!(
                (effects::MIN_BLUR_PX..=effects::MAX_BLUR_PX).contains(&item.blur_px),
                "{}: {}",
                item.id,
                item.blur_px
            );
            // No preset is the neutral grade: there is always a look.
            assert_ne!(item.to_effect_state(), EffectState::default(), "{}", item.id);
        }
        // Representative web descriptions are carried verbatim.
        assert_eq!(preset("cinematic-teal-orange").description, "Classic Hollywood color grade");
        assert_eq!(preset("mood-dramatic").description, "Moody high-contrast with vignette");
        assert_eq!(preset("stylized-hdr").description, "Hyper-detailed punchy clarity");
        assert_eq!(preset("vintage-vhs").category_label(), "Vintage");
    }

    // --- apply -------------------------------------------------------------

    #[test]
    fn apply_sets_every_field_from_the_preset() {
        // Teal & Orange: web eq contrast=1.15, saturation=1.1.
        let mut state = dirty_state();
        preset("cinematic-teal-orange").apply_to(&mut state);
        assert_eq!(state.brightness, 0.0);
        assert_eq!(state.contrast, 15.0);
        assert_eq!(state.saturation, 10.0);
        assert_eq!(state.blur_px, 0.0);
        assert!(state.enabled, "applying a preset enables the state");

        // Film Noir: web eq saturation=0, contrast=1.4, brightness=-0.05.
        let mut state = dirty_state();
        apply_preset(&mut state, preset("cinematic-noir"));
        assert_eq!(
            (state.brightness, state.contrast, state.saturation),
            (-5.0, 40.0, -100.0)
        );

        // Free-fn and method forms agree, and match to_effect_state().
        let mut via_method = dirty_state();
        preset("mood-moody").apply_to(&mut via_method);
        let mut via_fn = dirty_state();
        apply_preset(&mut via_fn, preset("mood-moody"));
        assert_eq!(via_method, via_fn);
        assert_eq!(via_method, preset("mood-moody").to_effect_state());
        assert_eq!(via_method, preset("mood-moody").effect_state());
    }

    #[test]
    fn apply_blur_presets_set_gblur_sigma_and_following_apply_clears_it() {
        // VHS: web blur radius 0.5 -> gblur sigma 0.5.
        let mut state = EffectState::default();
        assert!(apply_preset_by_id(&mut state, "vintage-vhs"));
        assert_eq!(state.blur_px, 0.5);
        assert_eq!(state.contrast, 15.0);
        assert_eq!(state.saturation, -20.0);

        // Dreamscape carries the strongest blur in the list.
        assert!(apply_preset_by_id(&mut state, "stylized-dreamscape"));
        assert_eq!(
            (state.brightness, state.contrast, state.saturation, state.blur_px),
            (18.0, -10.0, 15.0, 2.5)
        );

        // Applying replaces wholesale: a blur-less preset clears the blur.
        assert!(apply_preset_by_id(&mut state, "color-vibrant"));
        assert_eq!(state.blur_px, 0.0);
        assert_eq!(state.saturation, 40.0);
    }

    #[test]
    fn apply_by_unknown_id_leaves_state_untouched() {
        let mut state = dirty_state();
        assert!(!apply_preset_by_id(&mut state, "no-such-look"));
        assert!(!apply_preset_by_id(&mut state, ""));
        assert_eq!(state, dirty_state());
    }

    #[test]
    fn applied_preset_round_trips_to_web_eq_and_gblur_values() {
        // Applying a preset and rebuilding the ffmpeg fragment must give
        // back the web preset's eq/gblur values (effects.rs mapping).
        let cases: [(&str, &str); 5] = [
            ("cinematic-teal-orange", "eq=contrast=1.15:saturation=1.1"),
            ("cinematic-noir", "eq=brightness=-0.05:contrast=1.4:saturation=0"),
            ("vintage-vhs", "eq=contrast=1.15:saturation=0.8,gblur=sigma=0.5"),
            (
                "stylized-soft-glow",
                "eq=brightness=0.15:contrast=0.85:saturation=0.9,gblur=sigma=1.5",
            ),
            (
                "stylized-dreamscape",
                "eq=brightness=0.18:contrast=0.9:saturation=1.15,gblur=sigma=2.5",
            ),
        ];
        for (id, expected_filter) in cases {
            let state = preset(id).to_effect_state();
            assert_eq!(
                effects::build_eq_filter(&state).as_deref(),
                Some(expected_filter),
                "{id}"
            );
        }

        // Preview params for a greyscale preset.
        let params = preset("color-bw-classic").to_effect_state().to_preview_adjust_params();
        assert!((params[0] - 0.0).abs() < 1e-6, "{params:?}");
        assert!((params[1] - 1.1).abs() < 1e-6, "{params:?}");
        assert!((params[2] - 0.0).abs() < 1e-6, "{params:?}");
    }

    #[test]
    fn matches_state_tracks_the_applied_preset() {
        let teal = preset("cinematic-teal-orange");
        let mut state = dirty_state();
        assert!(!teal.matches_state(&state));

        teal.apply_to(&mut state);
        assert!(teal.matches_state(&state));
        assert!(!preset("cinematic-blockbuster").matches_state(&state));

        // Same values but disabled: the look is inert, so no match.
        state.enabled = false;
        assert!(!teal.matches_state(&state));

        // Hand-edited sliders break the match.
        state.enabled = true;
        state.saturation += 1.0;
        assert!(!teal.matches_state(&state));
    }
}
