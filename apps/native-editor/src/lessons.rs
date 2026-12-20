//! Learn-path lessons (MIGRATION 2.9): the six-lesson catalog, the
//! live-key text helper and the project-state completion predicates,
//! ported from web `components/onboarding/learn/{lessons,
//! lesson-keys,predicates}.ts`. Pure data and logic only -- the Learn
//! sheet UI (and the practice project, MIGRATION 2.10) is a separate
//! slice.
//!
//! Completion is decided from project state, never from clicks: a
//! lesson is done when the project reaches the state it teaches, no
//! matter how the user got there (keys, menus, drag, AI). The
//! predicates compare the current [`LessonSnapshot`] with a baseline
//! taken when the lesson became active.

use crate::model::{MediaType, Project, TrackType};
use crate::shortcuts_help::{shortcut_chords_for_action, SHORTCUTS};

// ---------------------------------------------------------------------
// Catalog (web `lessons.ts`)
// ---------------------------------------------------------------------

/// The six Learn lesson ids, in web order (`LessonId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LessonId {
    PlaceClip,
    Split,
    Delete,
    Title,
    Music,
    Export,
}

impl LessonId {
    /// Stable web id (`"place-clip"`, `"split"`, ...).
    pub const fn id(self) -> &'static str {
        match self {
            LessonId::PlaceClip => "place-clip",
            LessonId::Split => "split",
            LessonId::Delete => "delete",
            LessonId::Title => "title",
            LessonId::Music => "music",
            LessonId::Export => "export",
        }
    }

    /// Look an id up (exact, case-sensitive -- web ids are lowercase).
    pub fn from_id(id: &str) -> Option<Self> {
        LESSON_IDS.iter().copied().find(|lesson| lesson.id() == id)
    }
}

/// One Learn lesson (`LessonDef`): plain-language copy plus the hints a
/// future sheet needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LessonDef {
    pub id: LessonId,
    pub title: &'static str,
    /// One sentence; may contain `{splitKey}` / `{deleteKey}` (see
    /// [`render_lesson_text`]).
    pub instruction: &'static str,
    /// Shown briefly when the lesson completes.
    pub success: &'static str,
    /// Web CSS selector of the panel to point at ("Show me"); kept
    /// verbatim for parity, unused until the sheet is hosted.
    pub target: &'static str,
    /// Prefilled how-do-I question for "Ask AI to explain". It must
    /// never edit the project.
    pub explain_topic: &'static str,
    /// What "Do this step for me" asks the AI to do. `None` when the
    /// step needs the user (export).
    pub do_prompt: Option<&'static str>,
}

/// The six Learn lessons, in web order (`LESSONS`).
pub const LESSONS: &[LessonDef] = &[
    LessonDef {
        id: LessonId::PlaceClip,
        title: "Put a clip on the timeline",
        instruction: "Drag a clip from the Media panel onto the timeline.",
        success: "Nice. That block is your clip. Everything you do next happens on the timeline.",
        target: "[data-tour='timeline']",
        explain_topic: "how to put a clip from the media panel onto the timeline",
        do_prompt: Some("Add the first clip from my media library to the timeline."),
    },
    LessonDef {
        id: LessonId::Split,
        title: "Cut a clip in two",
        instruction: "Move the playhead to where you want to cut, then press {splitKey}.",
        success: "That's a split. One clip is now two, and you can treat each piece separately.",
        target: "[data-tour='timeline']",
        explain_topic: "how to split a clip at the playhead",
        do_prompt: Some("Split the clip on the timeline in two at the current playhead position."),
    },
    LessonDef {
        id: LessonId::Delete,
        title: "Remove the part you don't want",
        instruction: "Select the piece you don't want and press {deleteKey}.",
        success: "Gone. Undo is always one keypress away if you change your mind.",
        target: "[data-tour='timeline']",
        explain_topic: "how to select a clip piece and delete it from the timeline",
        do_prompt: Some("Delete the second piece of the split clip from the timeline."),
    },
    LessonDef {
        id: LessonId::Title,
        title: "Add a title",
        instruction: "Add a title. Open Text and click Title.",
        success: "Your title is on the timeline. Select it to change the words, font and colour.",
        target: "[data-tour='assets']",
        explain_topic: "how to add a title using the Text panel",
        do_prompt: Some("Add a short title text clip to the start of the timeline."),
    },
    LessonDef {
        id: LessonId::Music,
        title: "Add music and turn it down",
        instruction: "Add the music clip to the timeline, select it, then lower its Volume in the Inspector.",
        success: "Music under picture should sit quietly. You just balanced your first mix.",
        target: "[data-tour='inspector']",
        explain_topic: "how to add a music clip and lower its volume in the inspector",
        do_prompt: Some(
            "Add the music clip to the timeline on its own audio track and lower its volume so it sits under the picture.",
        ),
    },
    LessonDef {
        id: LessonId::Export,
        title: "Export your video",
        instruction: "Press Export and choose Start.",
        success: "You made a video.",
        target: "[data-editor-export-control]",
        explain_topic: "how to export my finished video",
        do_prompt: None,
    },
];

/// Every lesson id in catalog order (`LESSON_IDS`).
pub const LESSON_IDS: &[LessonId] = &[
    LessonId::PlaceClip,
    LessonId::Split,
    LessonId::Delete,
    LessonId::Title,
    LessonId::Music,
    LessonId::Export,
];

/// Practice project for the Learn path (web
/// `services/onboarding/practice-project.ts`): its name plus the
/// 1080p30 settings most people export at, so the export lesson is
/// realistic (`PRACTICE_PROJECT_NAME`/`PRACTICE_SETTINGS`).
pub const PRACTICE_PROJECT_NAME: &str = "Practice project";
pub const PRACTICE_WIDTH: u32 = 1920;
pub const PRACTICE_HEIGHT: u32 = 1080;
pub const PRACTICE_FRAME_RATE: f64 = 30.0;

/// Look a lesson up by id (`getLesson`); unknown ids return `None`.
pub fn get_lesson(id: &str) -> Option<&'static LessonDef> {
    LESSONS.iter().find(|lesson| lesson.id.id() == id)
}

/// Whether `id` names a catalog lesson (`isLessonId`).
pub fn is_lesson_id(id: &str) -> bool {
    LessonId::from_id(id).is_some()
}

// ---------------------------------------------------------------------
// Project snapshot + completion predicates (web `predicates.ts`)
// ---------------------------------------------------------------------

/// Media kind of one timeline clip (`SnapshotClip.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LessonClipKind {
    Video,
    Audio,
    Image,
}

/// One timeline clip in a [`LessonSnapshot`].
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotClip {
    pub id: String,
    pub kind: LessonClipKind,
    pub in_point: f64,
    pub out_point: f64,
    pub volume: f64,
}

/// Small serialisable summary of the project a predicate reads.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LessonSnapshot {
    /// Every media clip on the timeline, with its media kind (the
    /// track type is only a legacy hint).
    pub clips: Vec<SnapshotClip>,
    pub text_clip_count: usize,
    /// Queued/running export jobs plus an in-flight direct export.
    /// Grows when the user starts an export.
    pub export_activity: usize,
}

/// Snapshot of an empty project (`EMPTY_SNAPSHOT`), the default
/// baseline.
pub const EMPTY_SNAPSHOT: LessonSnapshot = LessonSnapshot {
    clips: Vec::new(),
    text_clip_count: 0,
    export_activity: 0,
};

fn media_kind(media_type: MediaType) -> LessonClipKind {
    match media_type {
        MediaType::Video => LessonClipKind::Video,
        MediaType::Audio => LessonClipKind::Audio,
        MediaType::Image => LessonClipKind::Image,
    }
}

/// Summarise `project`: every timeline clip with its media kind
/// resolved from the media library (an unknown media id falls back to
/// the legacy track hint -- audio track means audio, anything else
/// video, exactly like web), the text-clip count and the caller's
/// export activity.
pub fn snapshot_project(project: &Project, export_activity: usize) -> LessonSnapshot {
    let mut clips = Vec::new();
    for track in &project.timeline.tracks {
        for clip in &track.clips {
            let kind = project
                .media_library
                .items
                .iter()
                .find(|item| item.id == clip.media_id)
                .map(|item| media_kind(item.media_type))
                .unwrap_or(match track.track_type {
                    TrackType::Audio => LessonClipKind::Audio,
                    _ => LessonClipKind::Video,
                });
            clips.push(SnapshotClip {
                id: clip.id.clone(),
                kind,
                in_point: clip.in_point,
                out_point: clip.out_point,
                volume: clip.volume,
            });
        }
    }
    LessonSnapshot {
        clips,
        text_clip_count: project.text_clips.as_ref().map_or(0, Vec::len),
        export_activity,
    }
}

fn is_visual(clip: &SnapshotClip) -> bool {
    clip.kind != LessonClipKind::Audio
}

/// Clips on a visual lane (video or image), `visualClipCount`.
pub fn visual_clip_count(snapshot: &LessonSnapshot) -> usize {
    snapshot.clips.iter().filter(|clip| is_visual(clip)).count()
}

/// Volume tolerance for the music lesson (`VOLUME_EPSILON`).
const VOLUME_EPSILON: f64 = 0.001;

/// Whether lesson `id` is complete, comparing `now` against
/// `baseline` (the snapshot taken when the lesson became active).
pub fn is_lesson_complete(id: LessonId, now: &LessonSnapshot, baseline: &LessonSnapshot) -> bool {
    match id {
        // At least one clip on a video lane.
        LessonId::PlaceClip => visual_clip_count(now) >= 1,
        // The clip count increased since the lesson started (the split
        // made one clip two).
        LessonId::Split => visual_clip_count(now) > visual_clip_count(baseline),
        // A clip disappeared, or a surviving clip was trimmed (in/out
        // changed) since the lesson started.
        LessonId::Delete => {
            if visual_clip_count(now) < visual_clip_count(baseline) {
                return true;
            }
            now.clips.iter().filter(|clip| is_visual(clip)).any(|clip| {
                baseline
                    .clips
                    .iter()
                    .find(|before| before.id == clip.id)
                    .is_some_and(|before| {
                        before.in_point != clip.in_point || before.out_point != clip.out_point
                    })
            })
        }
        // A text clip exists.
        LessonId::Title => now.text_clip_count >= 1,
        // An audio clip exists and its volume is no longer the default
        // 1.0.
        LessonId::Music => now
            .clips
            .iter()
            .any(|clip| clip.kind == LessonClipKind::Audio && (clip.volume - 1.0).abs() > VOLUME_EPSILON),
        // An export was started (dialog confirmed or a job queued).
        LessonId::Export => now.export_activity > baseline.export_activity,
    }
}

/// [`is_lesson_complete`] against [`EMPTY_SNAPSHOT`] (the web default
/// baseline).
pub fn is_lesson_complete_from_start(id: LessonId, now: &LessonSnapshot) -> bool {
    is_lesson_complete(id, now, &EMPTY_SNAPSHOT)
}

// ---------------------------------------------------------------------
// Lesson text with live key labels (web `lesson-keys.ts`)
// ---------------------------------------------------------------------

/// Live bindings interpolated into lesson copy (`LessonKeys`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LessonKeys {
    pub split_key: String,
    pub delete_key: String,
}

impl LessonKeys {
    /// Shown when the user unbound the command; the menu path always
    /// exists (`FALLBACKS`).
    pub const SPLIT_FALLBACK: &'static str = "Split in the Edit menu";
    pub const DELETE_FALLBACK: &'static str = "Delete in the Edit menu";

    /// Both menu-path fallbacks.
    pub fn fallback() -> Self {
        Self {
            split_key: Self::SPLIT_FALLBACK.to_string(),
            delete_key: Self::DELETE_FALLBACK.to_string(),
        }
    }

    /// Build from formatted chord labels; a blank label falls back to
    /// its menu path, mirroring web `formatShortcut(id) || FALLBACK`.
    pub fn from_chords(split_key: &str, delete_key: &str) -> Self {
        let pick = |chord: &str, fallback: &str| {
            let chord = chord.trim();
            if chord.is_empty() {
                fallback.to_string()
            } else {
                chord.to_string()
            }
        };
        Self {
            split_key: pick(split_key, Self::SPLIT_FALLBACK),
            delete_key: pick(delete_key, Self::DELETE_FALLBACK),
        }
    }
}

/// Resolve the lesson keys from the shipped native shortcut catalog:
/// the first chord bound to the split action, and to the delete
/// action, with menu-path fallbacks. (Web reads the rebindable keymap
/// by command id; the native catalog is static, so the display rows
/// are the source.)
pub fn resolve_lesson_keys() -> LessonKeys {
    let first_chord = |action: &str| {
        shortcut_chords_for_action(SHORTCUTS, action)
            .into_iter()
            .next()
            .unwrap_or("")
    };
    LessonKeys::from_chords(
        first_chord("Split clip at playhead"),
        first_chord("Delete selected clip"),
    )
}

/// One piece of lesson copy: plain text or an interpolated key label
/// (`LessonTextPart`, rendered as `<kbd>` by the UI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LessonTextPart {
    Text(String),
    Key(String),
}

const LESSON_KEY_TOKENS: [&str; 2] = ["{splitKey}", "{deleteKey}"];

/// Split a lesson sentence into plain text and key parts so the UI can
/// render keys as `<kbd>` (`renderLessonText`). Only the two known
/// tokens are interpolated; braces in other text pass through.
pub fn render_lesson_text(template: &str, keys: &LessonKeys) -> Vec<LessonTextPart> {
    let mut parts = Vec::new();
    let mut remaining = template;
    loop {
        let next = LESSON_KEY_TOKENS
            .iter()
            .filter_map(|token| remaining.find(*token).map(|index| (index, *token)))
            .min_by_key(|(index, _)| *index);
        let Some((index, token)) = next else { break };
        if index > 0 {
            parts.push(LessonTextPart::Text(remaining[..index].to_string()));
        }
        let label = if token == "{splitKey}" {
            &keys.split_key
        } else {
            &keys.delete_key
        };
        parts.push(LessonTextPart::Key(label.clone()));
        remaining = &remaining[index + token.len()..];
    }
    if !remaining.is_empty() {
        parts.push(LessonTextPart::Text(remaining.to_string()));
    }
    parts
}

/// Plain-string form, for aria labels and the AI explain prompt
/// (`lessonTextToString`).
pub fn lesson_text_to_string(template: &str, keys: &LessonKeys) -> String {
    render_lesson_text(template, keys)
        .into_iter()
        .map(|part| match part {
            LessonTextPart::Text(text) => text,
            LessonTextPart::Key(label) => label,
        })
        .collect()
}


// ---------------------------------------------------------------------
// Learn sheet host state (T3128, MIGRATION 2.9)
// ---------------------------------------------------------------------

/// UI state of the Learn sheet: the active lesson, its baseline
/// snapshot (taken when it started) and the completed lessons.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LearnSheetState {
    pub active: Option<LessonId>,
    pub baseline: LessonSnapshot,
    pub completed: Vec<LessonId>,
    /// Most recently completed lesson (its success line shows).
    pub just_completed: Option<LessonId>,
}

impl LearnSheetState {
    /// Make `id` the active lesson with `now` as its baseline; a
    /// re-start of the already-active lesson is a no-op (use
    /// [`Self::restart`]).
    pub fn start(&mut self, id: LessonId, now: &LessonSnapshot) {
        if self.active == Some(id) {
            return;
        }
        self.restart(id, now);
    }

    /// Re-baseline `id` even when it is already active.
    pub fn restart(&mut self, id: LessonId, now: &LessonSnapshot) {
        self.active = Some(id);
        self.baseline = now.clone();
        self.just_completed = None;
    }

    /// Whether `id` is in the completed set.
    pub fn is_completed(&self, id: LessonId) -> bool {
        self.completed.contains(&id)
    }

    /// Check the active lesson against `now`; on completion record it
    /// (once), clear the active slot and return it.
    pub fn check(&mut self, now: &LessonSnapshot) -> Option<LessonId> {
        let id = self.active?;
        if !is_lesson_complete(id, now, &self.baseline) {
            return None;
        }
        if !self.is_completed(id) {
            self.completed.push(id);
        }
        self.active = None;
        self.just_completed = Some(id);
        Some(id)
    }
}

/// Outcome of one Learn sheet frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LearnSheetOutcome {
    /// A lesson was started this frame.
    pub started: Option<LessonId>,
    /// A lesson completed this frame.
    pub completed: Option<LessonId>,
    /// The practice-project button was pressed (the app builds and opens
    /// the scratch project).
    pub practice_requested: bool,
}

/// Render the Learn sheet: a per-lesson card with title, instruction
/// (live key labels), start/replay/restart, and the success line for the
/// just-completed lesson. Completion is state-based
/// ([`is_lesson_complete`]), never click-based. The AI explain /
/// do-for-me actions are not hosted yet.
pub fn render_learn_sheet(
    ui: &mut egui::Ui,
    state: &mut LearnSheetState,
    now: &LessonSnapshot,
    keys: &LessonKeys,
) -> LearnSheetOutcome {
    let mut outcome = LearnSheetOutcome::default();
    if let Some(completed) = state.check(now) {
        outcome.completed = Some(completed);
    }
    ui.strong("Lessons");
    ui.label(format!(
        "{} of {} done",
        state.completed.len(),
        LESSONS.len()
    ));
    ui.separator();
    for lesson in LESSONS {
        let done = state.is_completed(lesson.id);
        let active = state.active == Some(lesson.id);
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.strong(lesson.title);
                if done {
                    ui.weak("Done");
                } else if active {
                    ui.weak("In progress");
                }
            });
            ui.label(lesson_text_to_string(lesson.instruction, keys));
            if state.just_completed == Some(lesson.id) {
                ui.label(lesson.success);
            }
            ui.horizontal(|ui| {
                if active {
                    if ui.small_button("Restart").clicked() {
                        state.restart(lesson.id, now);
                        outcome.started = Some(lesson.id);
                    }
                } else if ui
                    .small_button(if done { "Replay" } else { "Start lesson" })
                    .clicked()
                {
                    state.start(lesson.id, now);
                    outcome.started = Some(lesson.id);
                }
            });
        });
    }
    ui.separator();
    if ui
        .button("Practice project")
        .on_hover_text("Start a scratch 1080p30 project with your media for the lessons")
        .clicked()
    {
        outcome.practice_requested = true;
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model;

    fn clip(
        id: &str,
        kind: LessonClipKind,
        in_point: f64,
        out_point: f64,
        volume: f64,
    ) -> SnapshotClip {
        SnapshotClip {
            id: id.to_string(),
            kind,
            in_point,
            out_point,
            volume,
        }
    }

    fn snap(clips: Vec<SnapshotClip>) -> LessonSnapshot {
        LessonSnapshot {
            clips,
            text_clip_count: 0,
            export_activity: 0,
        }
    }

    fn project(clips: &[(&str, &str)], media: &[(&str, &str)], texts: usize) -> model::Project {
        let media: Vec<String> = media
            .iter()
            .map(|(id, kind)| format!(r#"{{"id":"{id}","name":"{id}","type":"{kind}"}}"#))
            .collect();
        let tracks: Vec<String> = clips
            .iter()
            .enumerate()
            .map(|(index, (id, media_id))| {
                format!(
                    r#"{{"id":"t{index}","name":"Track {index}","type":"video",
                        "clips":[{{"id":"{id}","mediaId":"{media_id}","trackId":"t{index}",
                        "startTime":0,"duration":6,"inPoint":0,"outPoint":6,
                        "transform":{{"position":{{"x":0.5,"y":0.5}},
                        "scale":{{"x":1,"y":1}},"rotation":0,
                        "anchor":{{"x":0.5,"y":0.5}},"opacity":1}},
                        "volume":1}}]}}"#
                )
            })
            .collect();
        let texts: Vec<String> = (0..texts)
            .map(|index| {
                format!(
                    r#"{{"id":"x{index}","trackId":"t0","text":"Hi","startTime":0,
                        "duration":1,"inPoint":0,"outPoint":1,
                        "transform":{{"position":{{"x":0.5,"y":0.5}},
                        "scale":{{"x":1,"y":1}},"rotation":0,
                        "anchor":{{"x":0.5,"y":0.5}},"opacity":1}}}}"#
                )
            })
            .collect();
        let json = format!(
            r#"{{"id":"p","name":"P","createdAt":0,"modifiedAt":0,
                "settings":{{"width":1920,"height":1080,"frameRate":30,
                "sampleRate":48000,"channels":2}},
                "mediaLibrary":{{"items":[{}]}},
                "timeline":{{"duration":6,"markers":[],"tracks":[{}]}},
                "textClips":[{}]}}"#,
            media.join(","),
            tracks.join(","),
            texts.join(",")
        );
        serde_json::from_str(&json).expect("lesson fixture project parses")
    }

    // -- catalog ------------------------------------------------------

    #[test]
    fn catalog_mirrors_web_lessons_in_order() {
        let ids: Vec<&str> = LESSONS.iter().map(|lesson| lesson.id.id()).collect();
        assert_eq!(
            ids,
            ["place-clip", "split", "delete", "title", "music", "export"]
        );
        assert_eq!(LESSON_IDS.len(), LESSONS.len());
        for (index, lesson) in LESSONS.iter().enumerate() {
            assert_eq!(lesson.id, LESSON_IDS[index]);
            assert_eq!(get_lesson(lesson.id.id()), Some(lesson));
        }
        assert_eq!(get_lesson("nope"), None);
        assert!(is_lesson_id("split"));
        assert!(!is_lesson_id("Split"));
        assert!(!is_lesson_id(""));
        assert_eq!(LessonId::from_id(" title "), None, "ids are exact");
        // Export is the one step that needs the user.
        assert_eq!(get_lesson("export").unwrap().do_prompt, None);
        assert!(get_lesson("split").unwrap().do_prompt.is_some());
    }

    // -- predicates (ported from web predicates.test.ts) ---------------

    #[test]
    fn place_clip_needs_a_visual_lane_clip() {
        assert!(!is_lesson_complete_from_start(LessonId::PlaceClip, &snap(vec![])));
        assert!(is_lesson_complete_from_start(
            LessonId::PlaceClip,
            &snap(vec![clip("a", LessonClipKind::Video, 0.0, 6.0, 1.0)])
        ));
        // An audio-only clip does not count as a video-lane clip.
        assert!(!is_lesson_complete_from_start(
            LessonId::PlaceClip,
            &snap(vec![clip("m1", LessonClipKind::Audio, 0.0, 6.0, 1.0)])
        ));
    }

    #[test]
    fn split_needs_more_visual_clips_than_the_baseline() {
        let baseline = snap(vec![clip("a", LessonClipKind::Video, 0.0, 6.0, 1.0)]);
        assert!(!is_lesson_complete(LessonId::Split, &baseline, &baseline));
        let after = snap(vec![
            clip("a", LessonClipKind::Video, 0.0, 3.0, 1.0),
            clip("b", LessonClipKind::Video, 3.0, 6.0, 1.0),
        ]);
        assert!(is_lesson_complete(LessonId::Split, &after, &baseline));
        // Adding an audio clip is not a split.
        let audio_added = snap(vec![
            clip("a", LessonClipKind::Video, 0.0, 6.0, 1.0),
            clip("m1", LessonClipKind::Audio, 0.0, 6.0, 1.0),
        ]);
        assert!(!is_lesson_complete(LessonId::Split, &audio_added, &baseline));
    }

    #[test]
    fn delete_needs_a_lost_or_trimmed_visual_clip() {
        let baseline = snap(vec![
            clip("a", LessonClipKind::Video, 0.0, 6.0, 1.0),
            clip("b", LessonClipKind::Video, 6.0, 12.0, 1.0),
        ]);
        assert!(!is_lesson_complete(LessonId::Delete, &baseline, &baseline));
        let dropped = snap(vec![clip("a", LessonClipKind::Video, 0.0, 6.0, 1.0)]);
        assert!(is_lesson_complete(LessonId::Delete, &dropped, &baseline));
        // A surviving clip trimmed at either edge counts.
        for (in_point, out_point) in [(1.0, 6.0), (0.0, 4.0)] {
            let trimmed = snap(vec![
                clip("a", LessonClipKind::Video, in_point, out_point, 1.0),
                clip("b", LessonClipKind::Video, 6.0, 12.0, 1.0),
            ]);
            assert!(is_lesson_complete(LessonId::Delete, &trimmed, &baseline));
        }
        // Untouched or merely moved clips do not.
        let moved = snap(vec![clip("a", LessonClipKind::Video, 0.0, 6.0, 1.0)]);
        let untouched_baseline = snap(vec![clip("a", LessonClipKind::Video, 0.0, 6.0, 1.0)]);
        assert!(!is_lesson_complete(LessonId::Delete, &moved, &untouched_baseline));
    }

    #[test]
    fn title_needs_a_text_clip() {
        assert!(!is_lesson_complete_from_start(LessonId::Title, &snap(vec![])));
        let mut with_text = snap(vec![]);
        with_text.text_clip_count = 1;
        assert!(is_lesson_complete_from_start(LessonId::Title, &with_text));
    }

    #[test]
    fn music_needs_an_audio_clip_with_non_default_volume() {
        let audio = |volume| snap(vec![clip("m1", LessonClipKind::Audio, 0.0, 20.0, volume)]);
        assert!(!is_lesson_complete_from_start(LessonId::Music, &audio(1.0)));
        assert!(is_lesson_complete_from_start(LessonId::Music, &audio(0.3)));
        assert!(is_lesson_complete_from_start(LessonId::Music, &audio(1.4)));
        // Lowering a video clip's volume is not enough.
        assert!(!is_lesson_complete_from_start(
            LessonId::Music,
            &snap(vec![clip("a", LessonClipKind::Video, 0.0, 6.0, 0.2)])
        ));
        // The media kind decides, not the legacy track type: `snapshot_project`
        // resolves the kind from the media library, so an audio media item on a
        // video track still reads audio.
        let p = project(&[("m1", "m")], &[("m", "audio")], 0);
        let mut snapshot = snapshot_project(&p, 0);
        snapshot.clips[0].volume = 0.4;
        assert!(is_lesson_complete_from_start(LessonId::Music, &snapshot));
    }

    #[test]
    fn export_needs_activity_past_the_baseline() {
        let baseline = LessonSnapshot {
            export_activity: 2,
            ..EMPTY_SNAPSHOT
        };
        let same = LessonSnapshot {
            export_activity: 2,
            ..EMPTY_SNAPSHOT
        };
        let grown = LessonSnapshot {
            export_activity: 3,
            ..EMPTY_SNAPSHOT
        };
        assert!(!is_lesson_complete(LessonId::Export, &same, &baseline));
        assert!(is_lesson_complete(LessonId::Export, &grown, &baseline));
    }

    #[test]
    fn empty_baseline_never_completes_split_delete_or_export() {
        let empty = snap(vec![]);
        assert!(!is_lesson_complete(LessonId::Split, &empty, &EMPTY_SNAPSHOT));
        assert!(!is_lesson_complete(LessonId::Delete, &empty, &EMPTY_SNAPSHOT));
        assert!(!is_lesson_complete(LessonId::Export, &empty, &EMPTY_SNAPSHOT));
    }

    #[test]
    fn images_count_as_visual_clips() {
        assert_eq!(
            visual_clip_count(&snap(vec![clip("i", LessonClipKind::Image, 0.0, 6.0, 1.0)])),
            1
        );
    }

    // -- snapshot -----------------------------------------------------

    #[test]
    fn snapshot_reads_media_kind_texts_and_export_activity() {
        let p = project(
            &[("v1", "v"), ("m1", "m"), ("i1", "img")],
            &[("v", "video"), ("m", "audio"), ("img", "image")],
            2,
        );
        let snapshot = snapshot_project(&p, 7);
        let kinds: Vec<LessonClipKind> = snapshot.clips.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            [
                LessonClipKind::Video,
                LessonClipKind::Audio,
                LessonClipKind::Image
            ]
        );
        assert_eq!(snapshot.text_clip_count, 2);
        assert_eq!(snapshot.export_activity, 7);
    }

    #[test]
    fn snapshot_falls_back_to_the_track_hint_for_unknown_media() {
        // No media library entry: the track type decides (audio vs video),
        // exactly like web -- an image track still reads video there.
        let p = project(&[("x", "missing")], &[], 0);
        let snapshot = snapshot_project(&p, 0);
        assert_eq!(snapshot.clips[0].kind, LessonClipKind::Video);
        assert_eq!(snapshot.text_clip_count, 0);
    }

    // -- lesson text --------------------------------------------------

    #[test]
    fn lesson_text_splits_into_text_and_key_parts() {
        let keys = LessonKeys::from_chords("S", "Delete");
        assert_eq!(
            render_lesson_text("press {splitKey} now", &keys),
            vec![
                LessonTextPart::Text("press ".to_string()),
                LessonTextPart::Key("S".to_string()),
                LessonTextPart::Text(" now".to_string()),
            ]
        );
        // Adjacent tokens produce no empty text part; unknown braces pass through.
        assert_eq!(
            render_lesson_text("{splitKey}{deleteKey} {other}", &keys),
            vec![
                LessonTextPart::Key("S".to_string()),
                LessonTextPart::Key("Delete".to_string()),
                LessonTextPart::Text(" {other}".to_string()),
            ]
        );
        assert_eq!(lesson_text_to_string("{splitKey} then {deleteKey}", &keys), "S then Delete");
        assert_eq!(render_lesson_text("", &keys), vec![]);
    }

    #[test]
    fn blank_chords_fall_back_to_menu_paths() {
        let keys = LessonKeys::from_chords("", "");
        assert_eq!(keys, LessonKeys::fallback());
        assert_eq!(keys.split_key, "Split in the Edit menu");
        assert_eq!(keys.delete_key, "Delete in the Edit menu");
        // One blank field falls back alone.
        let mixed = LessonKeys::from_chords("Ctrl/Cmd+B", " ");
        assert_eq!(mixed.split_key, "Ctrl/Cmd+B");
        assert_eq!(mixed.delete_key, "Delete in the Edit menu");
    }

    #[test]
    fn native_catalog_resolves_default_split_and_delete_keys() {
        let keys = resolve_lesson_keys();
        assert_eq!(keys.split_key, "Ctrl/Cmd+B");
        assert_eq!(keys.delete_key, "Delete");
    }

    #[test]
    fn no_lesson_hardcodes_a_key_letter() {
        let keys = LessonKeys::from_chords("{splitKey}", "{deleteKey}");
        for lesson in LESSONS {
            assert!(!lesson.instruction.contains("Cmd+"));
            assert!(!lesson.instruction.contains("Ctrl+"));
            assert!(!lesson.instruction.contains('\u{2318}'));
            let parts = render_lesson_text(lesson.instruction, &keys);
            for part in parts {
                if let LessonTextPart::Text(text) = part {
                    assert!(!text.contains('{'), "uninterpolated token in {:?}", lesson.id);
                    assert!(!text.contains('}'), "uninterpolated token in {:?}", lesson.id);
                }
            }
        }
    }

    fn sheet_snapshot(visual: usize, texts: usize, export: usize) -> LessonSnapshot {
        LessonSnapshot {
            clips: (0..visual)
                .map(|i| SnapshotClip {
                    id: format!("c{i}"),
                    kind: LessonClipKind::Video,
                    in_point: 0.0,
                    out_point: 1.0,
                    volume: 1.0,
                })
                .collect(),
            text_clip_count: texts,
            export_activity: export,
        }
    }

    #[test]
    fn learn_sheet_state_completes_once_and_replays() {
        let mut state = LearnSheetState::default();
        let empty = LessonSnapshot::default();
        state.start(LessonId::PlaceClip, &empty);
        assert_eq!(state.active, Some(LessonId::PlaceClip));
        assert_eq!(state.check(&empty), None);
        let placed = sheet_snapshot(1, 0, 0);
        assert_eq!(state.check(&placed), Some(LessonId::PlaceClip));
        assert!(state.is_completed(LessonId::PlaceClip));
        assert_eq!(state.active, None);
        assert_eq!(state.just_completed, Some(LessonId::PlaceClip));
        // No double completion.
        assert_eq!(state.check(&placed), None);
        // Replay re-baselines against the current state, so the old
        // progress no longer counts.
        state.start(LessonId::Split, &placed);
        let split = sheet_snapshot(2, 0, 0);
        assert_eq!(state.check(&split), Some(LessonId::Split));
        state.start(LessonId::Split, &split);
        assert_eq!(state.check(&split), None);
        // Restart re-baselines an active lesson.
        state.restart(LessonId::Split, &split);
        assert_eq!(state.check(&split), None);
    }

    #[test]
    fn render_learn_sheet_smoke() {
        let ctx = egui::Context::default();
        let mut state = LearnSheetState::default();
        state.start(LessonId::Title, &LessonSnapshot::default());
        let now = sheet_snapshot(0, 1, 0);
        let keys = resolve_lesson_keys();
        let mut outcome = LearnSheetOutcome::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                outcome = render_learn_sheet(ui, &mut state, &now, &keys);
            });
        });
        assert_eq!(outcome.completed, Some(LessonId::Title));
        assert!(state.is_completed(LessonId::Title));
    }

    #[test]
    fn practice_project_constants_match_web() {
        assert_eq!(PRACTICE_PROJECT_NAME, "Practice project");
        assert_eq!((PRACTICE_WIDTH, PRACTICE_HEIGHT), (1920, 1080));
        assert_eq!(PRACTICE_FRAME_RATE, 30.0);
    }
}
