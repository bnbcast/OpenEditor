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
// AI help for the active lesson (web `learn/explain.ts`, T3138)
// ---------------------------------------------------------------------

/// The web `isAiConnected` rule (`explain.ts:8`): a base URL and model
/// are set, and the provider either has an API key or is the key-less
/// `compatible` kind (local servers). The active lesson bar only
/// offers "Ask AI to explain" / "Do this step for me" when this holds,
/// so the buttons never appear when the chat could not send.
pub fn ai_connected_for_lessons(
    base_url: &str,
    model: &str,
    api_key_set: bool,
    provider: &str,
) -> bool {
    !base_url.trim().is_empty()
        && !model.trim().is_empty()
        && (api_key_set || provider == "compatible")
}

/// `buildExplainPrompt` (`explain.ts:17`): the optional "Ask AI to
/// explain" prompt. Explain-only: it says so, and it only asks how to
/// do the step, so a well-behaved model answers in the chat without
/// calling any editing tool. `keys` resolves the live key labels in
/// the lesson sentence, exactly like the bar's own copy.
pub fn build_explain_prompt(lesson: &LessonDef, keys: &LessonKeys) -> String {
    let step = lesson_text_to_string(lesson.instruction, keys);
    format!(
        "I'm learning OpenReel. Please only explain. Do not edit, add, move or delete anything in my project, and do not use any editing tools. In two or three short, plain sentences, tell me {}. The lesson I'm on says: \"{}\"",
        lesson.explain_topic, step
    )
}

/// `buildDoStepPrompt` (`explain.ts:33`): a scoped edit request for
/// "Do this step for me", or `None` when the lesson has no `do_prompt`
/// (the export lesson needs the user). The chat shows the change
/// summary with Undo; the project change itself completes the lesson.
pub fn build_do_step_prompt(lesson: &LessonDef) -> Option<String> {
    let do_prompt = lesson.do_prompt?;
    Some(format!(
        "I'm learning OpenReel and want you to do just this one step for me, then stop and tell me in one sentence what you changed: {do_prompt} Do not make any other changes."
    ))
}


// ---------------------------------------------------------------------
// Learn sheet host state (T3128/T3130, MIGRATION 2.9)
// ---------------------------------------------------------------------
//
// Port of the web lesson-session runtime (`lesson-session.ts`) and its
// progress view (`useLessonProgress.ts`) without the zustand store:
// per-lesson states live in one struct, the baseline is captured when a
// lesson activates, and the success flash waits for an explicit
// "Next lesson" instead of a 1.6 s timer (a headless applier has no
// timer to honour; `CELEBRATE_MS` is the web value if one is added).

/// Number of Learn lessons (`LESSON_IDS.len()`, kept as a const for the
/// fixed-size state array).
pub const LESSON_COUNT: usize = 6;

/// Per-lesson progress (`OnboardingLessonState`): `todo`, `done` or
/// `skipped`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LessonState {
    #[default]
    Todo,
    Done,
    Skipped,
}

/// Progress summary for the sheet header / hub (`useLessonProgress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LessonProgress {
    /// The current lesson's definition, when a run is on one.
    pub current: Option<&'static LessonDef>,
    /// 1-based position of the current lesson (`0` when none).
    pub position: usize,
    pub total: usize,
    /// Lessons marked done (skipped ones do not count).
    pub done: usize,
    /// Lessons done or skipped.
    pub settled: usize,
    pub finished: bool,
    pub active: bool,
}

/// Runtime of one Learn run (`LessonSessionState` + the persisted lesson
/// map): per-lesson states, the active lesson, its baseline snapshot,
/// the success flash and the finished flag.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LearnSheetState {
    states: [LessonState; LESSON_COUNT],
    pub current: Option<LessonId>,
    /// Snapshot taken when the current lesson became active.
    pub baseline: LessonSnapshot,
    /// Lesson showing its success line before the next one starts.
    pub celebrating: Option<LessonId>,
    /// Every lesson is settled: the "You made a video." card is up.
    pub finished: bool,
    /// A run is up (the Lesson Bar is showing).
    pub active: bool,
    /// Baseline for the next lesson, taken the moment the previous one
    /// completed (web `pendingBaseline`).
    pending_baseline: Option<LessonSnapshot>,
}

impl LearnSheetState {
    fn index(id: LessonId) -> usize {
        LESSON_IDS
            .iter()
            .position(|lesson| *lesson == id)
            .unwrap_or(0)
    }

    /// State of one lesson.
    pub fn state_of(&self, id: LessonId) -> LessonState {
        self.states[Self::index(id)]
    }

    fn set_state(&mut self, id: LessonId, state: LessonState) {
        self.states[Self::index(id)] = state;
    }

    /// The next lesson still todo, searching forward from `after` and
    /// wrapping (`nextTodo`).
    pub fn next_todo(&self, after: Option<LessonId>) -> Option<LessonId> {
        let start = after
            .and_then(|after| LESSON_IDS.iter().position(|lesson| *lesson == after))
            .map(|index| index + 1)
            .unwrap_or(0);
        LESSON_IDS[start..]
            .iter()
            .chain(LESSON_IDS[..start].iter())
            .copied()
            .find(|id| self.state_of(*id) == LessonState::Todo)
    }

    fn activate(&mut self, id: LessonId, baseline: LessonSnapshot) {
        self.current = Some(id);
        self.baseline = baseline;
        self.celebrating = None;
        self.finished = false;
    }

    /// Start (or resume) a run (`beginLessons`): resume the stored
    /// current lesson while still todo, else the first todo; `from`
    /// jumps to a specific lesson (re-opening it when settled).
    /// Returns the lesson id, `None` when every lesson is settled.
    pub fn begin(&mut self, from: Option<LessonId>, now: &LessonSnapshot) -> Option<LessonId> {
        let id = from
            .or(self
                .current
                .filter(|id| self.state_of(*id) == LessonState::Todo))
            .or_else(|| self.next_todo(None))?;
        if from.is_some() {
            self.set_state(id, LessonState::Todo);
        }
        self.active = true;
        self.pending_baseline = None;
        self.activate(id, now.clone());
        Some(id)
    }

    /// Forget lesson progress (`resetLessons`).
    pub fn reset(&mut self) {
        self.states = [LessonState::Todo; LESSON_COUNT];
        self.current = None;
        self.celebrating = None;
        self.finished = false;
        self.pending_baseline = None;
    }

    fn finish_run(&mut self) {
        self.current = None;
        self.celebrating = None;
        self.finished = true;
    }

    fn proceed(&mut self, id: LessonId, now: &LessonSnapshot) {
        let baseline = self
            .pending_baseline
            .take()
            .unwrap_or_else(|| now.clone());
        match self.next_todo(Some(id)) {
            Some(next) => {
                self.activate(next, baseline);
                // Work done during the success flash may already
                // satisfy the next lesson (web `proceedFrom`).
                self.evaluate(now);
            }
            None => self.finish_run(),
        }
    }

    /// Settle `id` (`completeLesson`): `Done` shows the success line
    /// until [`Self::advance`], `Skipped` moves on immediately, and an
    /// already-settled lesson keeps its first result. Returns whether
    /// it settled.
    pub fn complete(&mut self, id: LessonId, how: LessonState, now: &LessonSnapshot) -> bool {
        if how == LessonState::Todo || self.state_of(id) != LessonState::Todo {
            return false;
        }
        self.set_state(id, how);
        if how == LessonState::Skipped {
            self.proceed(id, now);
            return true;
        }
        self.pending_baseline = Some(now.clone());
        self.celebrating = Some(id);
        true
    }

    /// Leave the success flash and activate the next lesson (the web
    /// timer's `proceedFrom`).
    pub fn advance(&mut self, now: &LessonSnapshot) {
        if let Some(celebrating) = self.celebrating.take() {
            self.proceed(celebrating, now);
        }
    }

    /// Leave the lessons; progress stays (`exitLessons`).
    pub fn exit(&mut self, now: &LessonSnapshot) {
        if let Some(celebrating) = self.celebrating.take() {
            self.proceed(celebrating, now);
        }
        self.active = false;
    }

    /// Re-check the current lesson against `now`
    /// (`evaluateCurrentLesson`): true when it just completed.
    pub fn evaluate(&mut self, now: &LessonSnapshot) -> bool {
        if !self.active || self.celebrating.is_some() || self.finished {
            return false;
        }
        let Some(id) = self.current else {
            return false;
        };
        if self.state_of(id) != LessonState::Todo || !is_lesson_complete(id, now, &self.baseline) {
            return false;
        }
        self.complete(id, LessonState::Done, now)
    }

    /// Header/hub summary (`useLessonProgress`).
    pub fn progress(&self) -> LessonProgress {
        let current = self.current.and_then(|id| get_lesson(id.id()));
        LessonProgress {
            current,
            position: current
                .map(|def| {
                    LESSON_IDS
                        .iter()
                        .position(|id| *id == def.id)
                        .unwrap_or(0)
                        + 1
                })
                .unwrap_or(0),
            total: LESSON_IDS.len(),
            done: self
                .states
                .iter()
                .filter(|state| **state == LessonState::Done)
                .count(),
            settled: self
                .states
                .iter()
                .filter(|state| **state != LessonState::Todo)
                .count(),
            finished: self.finished,
            active: self.active,
        }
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
    /// "Ask AI to explain" was pressed on this lesson (web
    /// `askAiToExplain`): the app opens AI Chat and sends
    /// [`build_explain_prompt`] for it.
    pub explain_requested: Option<LessonId>,
    /// "Do this step for me" was pressed (web `askAiToDoStep`): the app
    /// opens AI Chat and sends [`build_do_step_prompt`] for it.
    pub do_step_requested: Option<LessonId>,
}

/// Screen rects of the active lesson bar's AI help buttons for the
/// synthetic-pointer test harness (production callers use
/// [`render_learn_sheet`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LearnSheetRects {
    pub explain: Option<egui::Rect>,
    pub do_step: Option<egui::Rect>,
}

/// Render the Learn sheet: the active lesson bar (instruction, mark
/// done/skip/exit, success line + next, and when `ai_connected` the
/// web "Ask AI to explain" / "Do this step for me" buttons) or the
/// lesson hub, plus the practice-project entry. Completion is
/// state-based ([`is_lesson_complete`]), never click-based.
pub fn render_learn_sheet(
    ui: &mut egui::Ui,
    state: &mut LearnSheetState,
    now: &LessonSnapshot,
    keys: &LessonKeys,
    ai_connected: bool,
) -> LearnSheetOutcome {
    render_learn_sheet_tracked(ui, state, now, keys, ai_connected, None)
}

/// [`render_learn_sheet`] recording the AI help button rects into
/// `rects` (the tests drive real pointer press/release events at those
/// centres).
pub fn render_learn_sheet_tracked(
    ui: &mut egui::Ui,
    state: &mut LearnSheetState,
    now: &LessonSnapshot,
    keys: &LessonKeys,
    ai_connected: bool,
    mut rects: Option<&mut LearnSheetRects>,
) -> LearnSheetOutcome {
    let mut outcome = LearnSheetOutcome::default();
    if state.evaluate(now) {
        outcome.completed = state.celebrating;
    }
    let progress = state.progress();
    ui.strong("Lessons");
    ui.label(format!("{} of {} done", progress.done, progress.total));
    ui.separator();
    if state.finished {
        ui.label("You made a video.");
        if ui.button("Start over").clicked() {
            state.reset();
            if let Some(id) = state.begin(None, now) {
                outcome.started = Some(id);
            }
        }
    } else if let Some(current) = progress.current {
        ui.horizontal(|ui| {
            ui.strong(current.title);
            ui.weak(format!("{} of {}", progress.position, progress.total));
        });
        ui.label(lesson_text_to_string(current.instruction, keys));
        if state.celebrating == Some(current.id) {
            ui.label(current.success);
            if ui.button("Next lesson").clicked() {
                state.advance(now);
                if let Some(id) = state.current {
                    outcome.started = Some(id);
                }
            }
        } else {
            ui.horizontal(|ui| {
                if ui.button("Mark as done").clicked()
                    && state.complete(current.id, LessonState::Done, now)
                {
                    outcome.completed = Some(current.id);
                }
                if ui.button("Skip").clicked() {
                    state.complete(current.id, LessonState::Skipped, now);
                    if let Some(id) = state.current {
                        outcome.started = Some(id);
                    }
                }
                if ui.button("Exit").clicked() {
                    state.exit(now);
                }
            });
            if ai_connected {
                // Web `LessonBar.tsx:183-194`: the AI help buttons sit in
                // the action row only while a connection is configured;
                // "Do this step for me" is omitted for lessons without a
                // `do_prompt` (export).
                ui.horizontal(|ui| {
                    let explain = ui.button("Ask AI to explain");
                    if let Some(track) = rects.as_mut() {
                        track.explain = Some(explain.rect);
                    }
                    if explain.clicked() {
                        outcome.explain_requested = Some(current.id);
                    }
                    if build_do_step_prompt(current).is_some() {
                        let do_step = ui.button("Do this step for me");
                        if let Some(track) = rects.as_mut() {
                            track.do_step = Some(do_step.rect);
                        }
                        if do_step.clicked() {
                            outcome.do_step_requested = Some(current.id);
                        }
                    }
                });
            }
        }
    } else {
        for lesson in LESSONS {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.strong(lesson.title);
                    match state.state_of(lesson.id) {
                        LessonState::Done => {
                            ui.weak("Done");
                        }
                        LessonState::Skipped => {
                            ui.weak("Skipped");
                        }
                        LessonState::Todo => {
                            if ui.small_button("Start lesson").clicked() {
                                if let Some(id) = state.begin(Some(lesson.id), now) {
                                    outcome.started = Some(id);
                                }
                            }
                        }
                    }
                });
                ui.label(lesson_text_to_string(lesson.instruction, keys));
                if state.state_of(lesson.id) != LessonState::Todo && ui.small_button("Replay").clicked()
                {
                    if let Some(id) = state.begin(Some(lesson.id), now) {
                        outcome.started = Some(id);
                    }
                }
            });
        }
    }
    ui.separator();
    if ui
        .button("Practice project")
        .on_hover_text("Pick the practice clips or your own clip to start the lessons")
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

    fn run_learn_frame(
        ctx: &egui::Context,
        state: &mut LearnSheetState,
        now: &LessonSnapshot,
        keys: &LessonKeys,
    ) -> LearnSheetOutcome {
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
                outcome = render_learn_sheet(ui, state, now, keys, false);
            });
        });
        outcome
    }

    fn run_learn_tracked_frame(
        ctx: &egui::Context,
        time: f64,
        events: Vec<egui::Event>,
        state: &mut LearnSheetState,
        now: &LessonSnapshot,
        keys: &LessonKeys,
        ai_connected: bool,
    ) -> (LearnSheetOutcome, LearnSheetRects) {
        let mut outcome = LearnSheetOutcome::default();
        let mut rects = LearnSheetRects::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                outcome = render_learn_sheet_tracked(
                    ui,
                    state,
                    now,
                    keys,
                    ai_connected,
                    Some(&mut rects),
                );
            });
        });
        (outcome, rects)
    }

    /// Real pointer harness for the lesson bar's AI help buttons (same
    /// settle -> hover -> press -> release sequence as the coach-click
    /// and pick-footage tests).
    fn click_learn_button(
        ctx: &egui::Context,
        time: &mut f64,
        state: &mut LearnSheetState,
        now: &LessonSnapshot,
        keys: &LessonKeys,
        ai_connected: bool,
        pick: fn(&LearnSheetRects) -> Option<egui::Rect>,
    ) -> (LearnSheetOutcome, LearnSheetRects) {
        let mut rects = LearnSheetRects::default();
        for _ in 0..3 {
            *time += 0.05;
            rects = run_learn_tracked_frame(ctx, *time, vec![], state, now, keys, ai_connected).1;
        }
        let rect = pick(&rects).expect("button rect settled");
        assert!(rect.width() > 0.0 && rect.height() > 0.0, "rect {rect:?}");
        assert!(
            rect.min.x >= 0.0
                && rect.min.y >= 0.0
                && rect.max.x <= 800.0
                && rect.max.y <= 600.0,
            "button rect {rect:?} must sit inside the 800x600 test screen"
        );
        let center = rect.center();
        for _ in 0..2 {
            *time += 0.05;
            let _ = run_learn_tracked_frame(
                ctx,
                *time,
                vec![egui::Event::PointerMoved(center)],
                state,
                now,
                keys,
                ai_connected,
            );
        }
        let button = |pressed: bool| {
            vec![
                egui::Event::PointerMoved(center),
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        *time += 0.05;
        let (pressed_outcome, _) = run_learn_tracked_frame(
            ctx, *time, button(true), state, now, keys, ai_connected,
        );
        assert_eq!(pressed_outcome, LearnSheetOutcome::default());
        *time += 0.05;
        run_learn_tracked_frame(ctx, *time, button(false), state, now, keys, ai_connected)
    }

    #[test]
    fn lesson_session_rotates_skips_finishes_and_resets() {
        assert_eq!(LESSON_COUNT, LESSON_IDS.len());
        let empty = LessonSnapshot::default();
        let mut state = LearnSheetState::default();
        assert_eq!(state.begin(None, &empty), Some(LessonId::PlaceClip));
        assert!(state.active);
        assert_eq!(state.progress().position, 1);
        // Completing shows the success flash; advance activates the next
        // lesson with the baseline taken at completion time.
        let placed = sheet_snapshot(1, 0, 0);
        assert!(state.evaluate(&placed));
        assert_eq!(state.celebrating, Some(LessonId::PlaceClip));
        assert_eq!(state.state_of(LessonId::PlaceClip), LessonState::Done);
        state.advance(&placed);
        assert_eq!(state.current, Some(LessonId::Split));
        // Skip settles immediately and moves on.
        assert!(state.complete(LessonId::Split, LessonState::Skipped, &placed));
        assert_eq!(state.state_of(LessonId::Split), LessonState::Skipped);
        assert_eq!(state.current, Some(LessonId::Delete));
        // A double trigger keeps the first result.
        assert!(!state.complete(LessonId::Split, LessonState::Done, &empty));
        // Settle the rest: the run finishes.
        for id in [
            LessonId::Delete,
            LessonId::Title,
            LessonId::Music,
            LessonId::Export,
        ] {
            state.complete(id, LessonState::Skipped, &empty);
        }
        assert!(state.finished);
        assert_eq!(state.current, None);
        let progress = state.progress();
        assert_eq!((progress.done, progress.settled, progress.total), (1, 6, 6));
        // Reset returns to the hub.
        state.reset();
        assert_eq!(state.progress().settled, 0);
        assert!(!state.finished);
    }

    #[test]
    fn render_learn_sheet_smoke_hub_and_active() {
        let ctx = egui::Context::default();
        let keys = resolve_lesson_keys();
        let mut state = LearnSheetState::default();
        // Hub frame, no input: renders but mutates nothing.
        let hub = run_learn_frame(&ctx, &mut state, &LessonSnapshot::default(), &keys);
        assert_eq!(hub, LearnSheetOutcome::default());
        assert!(!state.active);
        // Active title lesson completes from state on the next frame.
        state.begin(Some(LessonId::Title), &LessonSnapshot::default());
        let outcome = run_learn_frame(&ctx, &mut state, &sheet_snapshot(0, 1, 0), &keys);
        assert_eq!(outcome.completed, Some(LessonId::Title));
        assert_eq!(state.celebrating, Some(LessonId::Title));
    }

    #[test]
    fn ai_connected_rule_matches_web_explain() {
        // Web `isAiConnected`: baseUrl && model && (apiKey || provider === "compatible").
        assert!(ai_connected_for_lessons(
            "http://localhost:11434/v1",
            "llama3",
            false,
            "compatible"
        ));
        assert!(ai_connected_for_lessons(
            "https://api.openai.com/v1",
            "gpt-4o",
            true,
            "openai"
        ));
        assert!(ai_connected_for_lessons(
            "https://api.anthropic.com/v1",
            "claude",
            true,
            "anthropic"
        ));
        // Blank base URL or model never counts, even with a key.
        assert!(!ai_connected_for_lessons("", "gpt-4o", true, "openai"));
        assert!(!ai_connected_for_lessons("   ", "gpt-4o", true, "openai"));
        assert!(!ai_connected_for_lessons(
            "https://api.openai.com/v1",
            "  ",
            true,
            "openai"
        ));
        // A keyed provider without a key is not connected.
        assert!(!ai_connected_for_lessons(
            "https://api.openai.com/v1",
            "gpt-4o",
            false,
            "openai"
        ));
        assert!(!ai_connected_for_lessons(
            "https://api.anthropic.com/v1",
            "claude",
            false,
            "anthropic"
        ));
    }

    #[test]
    fn explain_and_do_step_prompts_match_web_explain() {
        let keys = LessonKeys::from_chords("Ctrl+B", "Del");
        let split = get_lesson("split").unwrap();
        assert_eq!(
            build_explain_prompt(split, &keys),
            "I'm learning OpenReel. Please only explain. Do not edit, add, move or delete anything in my project, and do not use any editing tools. In two or three short, plain sentences, tell me how to split a clip at the playhead. The lesson I'm on says: \"Move the playhead to where you want to cut, then press Ctrl+B.\""
        );
        // Keys resolve inside the quoted step; the prompt stays explain-only.
        let delete = get_lesson("delete").unwrap();
        let delete_prompt = build_explain_prompt(delete, &keys);
        assert!(delete_prompt.contains("The lesson I'm on says: \"Select the piece you don't want and press Del.\""));
        assert!(delete_prompt.starts_with("I'm learning OpenReel. Please only explain. Do not edit, add, move or delete anything in my project, and do not use any editing tools. "));

        // "Do this step for me": scoped edit request for the lesson's doPrompt.
        assert_eq!(
            build_do_step_prompt(split).as_deref(),
            Some(
                "I'm learning OpenReel and want you to do just this one step for me, then stop and tell me in one sentence what you changed: Split the clip on the timeline in two at the current playhead position. Do not make any other changes."
            )
        );
        let music = get_lesson("music").unwrap();
        assert_eq!(
            build_do_step_prompt(music).as_deref(),
            Some(
                "I'm learning OpenReel and want you to do just this one step for me, then stop and tell me in one sentence what you changed: Add the music clip to the timeline on its own audio track and lower its volume so it sits under the picture. Do not make any other changes."
            )
        );
        // Export has no doPrompt: explain still works, do-step is absent.
        let export = get_lesson("export").unwrap();
        assert_eq!(build_do_step_prompt(export), None);
        assert!(build_explain_prompt(export, &keys).contains("tell me how to export my finished video."));
        for lesson in LESSONS {
            assert!(!build_explain_prompt(lesson, &keys).is_empty());
            assert_eq!(build_do_step_prompt(lesson).is_some(), lesson.do_prompt.is_some());
        }
    }

    #[test]
    fn learn_sheet_ai_buttons_appear_only_when_connected_and_click_through() {
        type PickFn = fn(&LearnSheetRects) -> Option<egui::Rect>;
        let keys = LessonKeys::from_chords("Ctrl+B", "Del");
        let empty = LessonSnapshot::default();

        // Connected: active PlaceClip lesson offers both buttons and each
        // click reports its own request for the current lesson.
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut state = LearnSheetState::default();
        state.begin(Some(LessonId::PlaceClip), &empty);
        let (outcome, rects) =
            run_learn_tracked_frame(&ctx, time, vec![], &mut state, &empty, &keys, true);
        assert_eq!(outcome, LearnSheetOutcome::default());
        assert!(rects.explain.is_some());
        assert!(rects.do_step.is_some());

        let (outcome, _) = click_learn_button(
            &ctx,
            &mut time,
            &mut state,
            &empty,
            &keys,
            true,
            (|rects: &LearnSheetRects| rects.explain) as PickFn,
        );
        assert_eq!(
            outcome,
            LearnSheetOutcome {
                explain_requested: Some(LessonId::PlaceClip),
                ..Default::default()
            }
        );
        let (outcome, _) = click_learn_button(
            &ctx,
            &mut time,
            &mut state,
            &empty,
            &keys,
            true,
            (|rects: &LearnSheetRects| rects.do_step) as PickFn,
        );
        assert_eq!(
            outcome,
            LearnSheetOutcome {
                do_step_requested: Some(LessonId::PlaceClip),
                ..Default::default()
            }
        );
        // Neither click changed the lesson state: the bar stays put.
        assert_eq!(state.current, Some(LessonId::PlaceClip));
        assert_eq!(state.state_of(LessonId::PlaceClip), LessonState::Todo);

        // Connected + export lesson: explain only (no doPrompt).
        let mut export_state = LearnSheetState::default();
        export_state.begin(Some(LessonId::Export), &empty);
        let (_, rects) = run_learn_tracked_frame(
            &ctx,
            time + 1.0,
            vec![],
            &mut export_state,
            &empty,
            &keys,
            true,
        );
        assert!(rects.explain.is_some());
        assert!(rects.do_step.is_none());
        let mut export_time = time + 1.0;
        let (outcome, _) = click_learn_button(
            &ctx,
            &mut export_time,
            &mut export_state,
            &empty,
            &keys,
            true,
            (|rects: &LearnSheetRects| rects.explain) as PickFn,
        );
        assert_eq!(outcome.explain_requested, Some(LessonId::Export));
        assert_eq!(outcome.do_step_requested, None);

        // Not connected: the buttons are not rendered at all.
        let offline_ctx = egui::Context::default();
        let mut offline_state = LearnSheetState::default();
        offline_state.begin(Some(LessonId::PlaceClip), &empty);
        let (outcome, rects) = run_learn_tracked_frame(
            &offline_ctx,
            0.0,
            vec![],
            &mut offline_state,
            &empty,
            &keys,
            false,
        );
        assert_eq!(outcome, LearnSheetOutcome::default());
        assert!(rects.explain.is_none());
        assert!(rects.do_step.is_none());

        // Celebrating (success flash) swaps the action row for "Next
        // lesson": no AI buttons while the success line is up.
        let mut done_state = LearnSheetState::default();
        done_state.begin(Some(LessonId::PlaceClip), &empty);
        let placed = sheet_snapshot(1, 0, 0);
        let (outcome, rects) = run_learn_tracked_frame(
            &offline_ctx,
            0.05,
            vec![],
            &mut done_state,
            &placed,
            &keys,
            true,
        );
        assert_eq!(outcome.completed, Some(LessonId::PlaceClip));
        assert!(rects.explain.is_none());
        assert!(rects.do_step.is_none());
    }

    #[test]
    fn practice_project_constants_match_web() {
        assert_eq!(PRACTICE_PROJECT_NAME, "Practice project");
        assert_eq!((PRACTICE_WIDTH, PRACTICE_HEIGHT), (1920, 1080));
        assert_eq!(PRACTICE_FRAME_RATE, 30.0);
    }
}
