//! Learn sheet L1 "Pick your practice footage" stage (MIGRATION 2.10,
//! T3137): ports web `components/onboarding/learn/PickFootage.tsx` and
//! `PracticeClipStrip.tsx`.
//!
//! The stage is pure UI state over the T3136 pack helpers: the practice
//! card (gated on a readable video in the shipped pack) shows the clip
//! strip (`clip_strip_entries`: up to three videos with name, size and
//! `m:ss` length), the own-clip card opens the host file picker, and the
//! busy state renders the runner's `PracticeProgress` stage text with
//! its whole-percent bar plus the failure line. The app (`app.rs`)
//! executes the chosen flow against its `PracticeHost` and feeds the
//! resulting state back here; nothing in this module touches files or
//! the project.

use crate::lessons::LessonId;
use crate::practice::{clip_strip_entries, PracticeProgress, SampleClipInfo};

/// Web `PickFootage` copy (kept verbatim so i18n keys and tests line up).
pub const PICK_TITLE: &str = "Pick your practice footage";
pub const PICK_SUBTITLE: &str =
    "Six short, hands-on lessons on a real project. About 10 minutes, and you can leave any time.";
pub const FOOTAGE_CHOICES_LABEL: &str = "Footage choices";
pub const PRACTICE_CARD_TITLE: &str = "Use the practice clips";
pub const PRACTICE_CARD_BLURB: &str =
    "Three short clips and a music track made for learning. Nothing to download.";
pub const RECOMMENDED_BADGE: &str = "Recommended";
pub const OWN_CARD_TITLE: &str = "Use my own clip";
pub const OWN_CARD_BLURB: &str =
    "Pick a video from your computer. The lessons work with any footage.";
pub const BACK_TO_LESSONS_LABEL: &str = "Lesson list";

/// Which card started the Learn project (the web `Choice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickChoice {
    /// "Use the practice clips" (Recommended).
    Practice,
    /// "Use my own clip" (file picker).
    Own,
}

/// State of the pick stage (`PickFootage`'s busy/progress/error plus
/// the lesson a launch should start at, from the Lesson Hub rows).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PracticePickState {
    /// The card currently running, `None` when idle.
    pub busy: Option<PickChoice>,
    /// Latest runner stage while `busy` is set.
    pub progress: Option<PracticeProgress>,
    /// Failure line shown under the cards (`PracticeError::message` or
    /// a host error); cleared when the next run starts.
    pub error: Option<String>,
    /// Start the lessons at this lesson (web `fromLesson`).
    pub from_lesson: Option<LessonId>,
}

impl PracticePickState {
    /// Back to idle (reopening the stage drops stale progress/error).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// A run started: remember the choice, drop the previous error and
    /// progress (web `setBusy(choice); setError(null)`).
    pub fn begin(&mut self, choice: PickChoice) {
        self.busy = Some(choice);
        self.progress = None;
        self.error = None;
    }

    /// The file dialog was dismissed: idle again, nothing reported.
    pub fn cancel(&mut self) {
        self.busy = None;
        self.progress = None;
    }

    /// The project exists and the lesson bar is up.
    pub fn finish_ok(&mut self) {
        self.busy = None;
        self.progress = None;
        self.error = None;
        self.from_lesson = None;
    }

    /// The run failed: show `message`, idle again (web `catch`).
    pub fn fail(&mut self, message: impl Into<String>) {
        self.busy = None;
        self.progress = None;
        self.error = Some(message.into());
    }

    /// Whether a card's start flow is running (cards + dialog locked).
    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    /// Whole-percent value for the progress bar (`0` without progress).
    pub fn percent(&self) -> u32 {
        self.progress
            .as_ref()
            .map_or(0, PracticeProgress::percent)
    }
}

/// What the pick stage wants the host to do after this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PickFootageOutcome {
    /// "Use the practice clips" was pressed.
    pub practice_requested: bool,
    /// "Use my own clip" was pressed.
    pub own_requested: bool,
    /// "Lesson list" was pressed (back to the hub/lesson bar).
    pub back_requested: bool,
}

/// Screen rects of the pick stage buttons for the synthetic-pointer test
/// harness (production callers use [`render_pick_footage`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PickFootageRects {
    pub practice: Option<egui::Rect>,
    pub own: Option<egui::Rect>,
    pub back: Option<egui::Rect>,
}

/// Render the L1 pick stage. `practice_ready` gates the practice card
/// (web `practiceReady !== false`: hidden when the pack has no readable
/// video); `clips` is the manifest listing used for the clip strip.
pub fn render_pick_footage(
    ui: &mut egui::Ui,
    state: &mut PracticePickState,
    practice_ready: bool,
    clips: &[SampleClipInfo],
) -> PickFootageOutcome {
    render_pick_footage_tracked(ui, state, practice_ready, clips, None)
}

/// [`render_pick_footage`] recording the button rects into `rects` (the
/// tests drive real pointer press/release events at those centres).
pub fn render_pick_footage_tracked(
    ui: &mut egui::Ui,
    state: &mut PracticePickState,
    practice_ready: bool,
    clips: &[SampleClipInfo],
    rects: Option<&mut PickFootageRects>,
) -> PickFootageOutcome {
    let mut outcome = PickFootageOutcome::default();
    let busy = state.is_busy();
    let mut practice_rect = None;
    let mut own_rect = None;

    ui.vertical_centered(|ui| {
        ui.heading(PICK_TITLE);
        ui.label(PICK_SUBTITLE);
    });
    ui.add_space(8.0);
    ui.label(egui::RichText::new(FOOTAGE_CHOICES_LABEL).weak());
    // T3137 fix: the two cards stack vertically, each inside an explicit
    // `ui.vertical` block. A `horizontal_wrapped` row put the second card
    // (and its button rect) past the right edge of an 800px panel, so the
    // own-clip card was clipped and its synthetic click missed; the explicit
    // vertical blocks also keep button / blurb / clip-strip order fixed
    // regardless of the parent layout (a group inherits its parent's
    // layout, which reflowed the card into a single wrapped row).
    ui.vertical(|ui| {
        if practice_ready {
            ui.group(|ui| {
                ui.vertical(|ui| {
                    ui.set_min_width(250.0);
                    ui.horizontal(|ui| {
                        let response =
                            ui.add_enabled(!busy, egui::Button::new(PRACTICE_CARD_TITLE));
                        practice_rect = Some(response.rect);
                        if response.clicked() {
                            outcome.practice_requested = true;
                        }
                        ui.weak(RECOMMENDED_BADGE);
                        if state.busy == Some(PickChoice::Practice) {
                            ui.spinner();
                        }
                    });
                    ui.label(PRACTICE_CARD_BLURB);
                    let strip = clip_strip_entries(clips);
                    if !strip.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            for (clip, length) in strip {
                                ui.group(|ui| {
                                    ui.strong(clip.name.as_str());
                                    ui.weak(length.as_str());
                                    if let (Some(width), Some(height)) = (clip.width, clip.height)
                                    {
                                        ui.label(
                                            egui::RichText::new(format!("{width}x{height}"))
                                                .small(),
                                        );
                                    }
                                });
                            }
                        });
                    }
                });
            });
            ui.add_space(6.0);
        }
        ui.group(|ui| {
            ui.vertical(|ui| {
                ui.set_min_width(250.0);
                ui.horizontal(|ui| {
                    let response = ui.add_enabled(!busy, egui::Button::new(OWN_CARD_TITLE));
                    own_rect = Some(response.rect);
                    if response.clicked() {
                        outcome.own_requested = true;
                    }
                    if state.busy == Some(PickChoice::Own) {
                        ui.spinner();
                    }
                });
                ui.label(OWN_CARD_BLURB);
            });
        });
    });

    if busy {
        if let Some(progress) = &state.progress {
            ui.add_space(8.0);
            let percent = progress.percent();
            ui.horizontal(|ui| {
                ui.label(progress.stage.as_str());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("{percent}%"));
                });
            });
            ui.add(
                egui::ProgressBar::new(percent as f32 / 100.0)
                    .desired_width(ui.available_width()),
            );
        }
    }
    if let Some(error) = state.error.as_deref() {
        ui.add_space(6.0);
        ui.colored_label(ui.visuals().error_fg_color, error);
    }

    ui.separator();
    let back = ui.add_enabled(!busy, egui::Button::new(BACK_TO_LESSONS_LABEL));
    if back.clicked() {
        outcome.back_requested = true;
    }
    if let Some(track) = rects {
        track.practice = practice_rect;
        track.own = own_rect;
        track.back = Some(back.rect);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::practice::{list_samples, SampleKind};
    use std::path::Path;

    const SHIPPED_SAMPLES_DIR: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../desktop/resources/samples"
    );

    fn run_frame(
        ctx: &egui::Context,
        time: f64,
        events: Vec<egui::Event>,
        state: &mut PracticePickState,
        practice_ready: bool,
        clips: &[SampleClipInfo],
    ) -> (PickFootageOutcome, PickFootageRects) {
        let mut outcome = PickFootageOutcome::default();
        let mut rects = PickFootageRects::default();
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
                outcome =
                    render_pick_footage_tracked(ui, state, practice_ready, clips, Some(&mut rects));
            });
        });
        (outcome, rects)
    }

    /// Real pointer harness: hover the settled button centre, press and
    /// release on separate frames (like the T3110 coach-click tests).
    fn click_button(
        ctx: &egui::Context,
        time: &mut f64,
        state: &mut PracticePickState,
        practice_ready: bool,
        clips: &[SampleClipInfo],
        pick: impl Fn(&PickFootageRects) -> Option<egui::Rect>,
    ) -> PickFootageOutcome {
        let mut target = None;
        for _ in 0..3 {
            *time += 0.05;
            let (_, rects) = run_frame(ctx, *time, vec![], state, practice_ready, clips);
            target = pick(&rects);
        }
        let rect = target.expect("button rect settled");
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
            let _ = run_frame(
                ctx,
                *time,
                vec![egui::Event::PointerMoved(center)],
                state,
                practice_ready,
                clips,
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
        let (pressed_outcome, _) = run_frame(
            ctx,
            *time,
            button(true),
            state,
            practice_ready,
            clips,
        );
        assert_eq!(pressed_outcome, PickFootageOutcome::default());
        *time += 0.05;
        run_frame(ctx, *time, button(false), state, practice_ready, clips).0
    }

    #[test]
    fn pick_copy_matches_web_pickfootage() {
        assert_eq!(PICK_TITLE, "Pick your practice footage");
        assert_eq!(
            PICK_SUBTITLE,
            "Six short, hands-on lessons on a real project. About 10 minutes, and you can leave any time."
        );
        assert_eq!(FOOTAGE_CHOICES_LABEL, "Footage choices");
        assert_eq!(PRACTICE_CARD_TITLE, "Use the practice clips");
        assert_eq!(
            PRACTICE_CARD_BLURB,
            "Three short clips and a music track made for learning. Nothing to download."
        );
        assert_eq!(RECOMMENDED_BADGE, "Recommended");
        assert_eq!(OWN_CARD_TITLE, "Use my own clip");
        assert_eq!(
            OWN_CARD_BLURB,
            "Pick a video from your computer. The lessons work with any footage."
        );
    }

    #[test]
    fn pick_state_transitions_cover_busy_progress_error_and_cancel() {
        let mut state = PracticePickState::default();
        assert!(!state.is_busy());
        assert_eq!(state.percent(), 0);

        state.begin(PickChoice::Practice);
        assert_eq!(state.busy, Some(PickChoice::Practice));
        assert!(state.is_busy());
        assert_eq!(state.error, None);
        state.progress = Some(PracticeProgress {
            stage: "Adding practice-aurora.mp4".to_string(),
            done: 1,
            total: 4,
        });
        assert_eq!(state.percent(), 25);

        state.fail("None of those files could be imported. Try a different clip.");
        assert_eq!(state.busy, None);
        assert!(!state.is_busy());
        assert_eq!(state.progress, None);
        assert_eq!(
            state.error.as_deref(),
            Some("None of those files could be imported. Try a different clip.")
        );
        assert_eq!(state.percent(), 0);

        // Starting again clears the old error; a cancelled picker just idles.
        state.begin(PickChoice::Own);
        assert_eq!(state.busy, Some(PickChoice::Own));
        assert_eq!(state.error, None);
        state.cancel();
        assert_eq!(state.busy, None);

        state.from_lesson = Some(LessonId::Split);
        state.begin(PickChoice::Own);
        state.progress = Some(PracticeProgress {
            stage: "Ready".to_string(),
            done: 1,
            total: 1,
        });
        state.finish_ok();
        assert_eq!(state, PracticePickState::default());
    }

    #[test]
    fn render_pick_footage_smoke_with_and_without_pack() {
        let ctx = egui::Context::default();
        let clips = list_samples(Path::new(SHIPPED_SAMPLES_DIR));
        assert!(clips.iter().any(|clip| clip.kind == SampleKind::Video));
        let mut state = PracticePickState::default();
        let mut time = 0.0;

        // Missing pack: only the own-clip card renders; no input, no outcome.
        let (outcome, rects) = run_frame(&ctx, time, vec![], &mut state, false, &[]);
        assert_eq!(outcome, PickFootageOutcome::default());
        assert!(rects.practice.is_none());
        assert!(rects.own.is_some());
        assert!(rects.back.is_some());
        assert_eq!(state, PracticePickState::default());

        // Shipped pack: practice card with the three-video strip renders.
        time += 0.05;
        let (outcome, rects) = run_frame(&ctx, time, vec![], &mut state, true, &clips);
        assert_eq!(outcome, PickFootageOutcome::default());
        assert!(rects.practice.is_some());
        assert_eq!(state, PracticePickState::default());

        // Busy with progress and an error line still renders cleanly.
        state.begin(PickChoice::Practice);
        state.progress = Some(PracticeProgress {
            stage: "Adding practice-aurora.mp4".to_string(),
            done: 1,
            total: 4,
        });
        assert_eq!(state.percent(), 25);
        time += 0.05;
        let (outcome, _) = run_frame(&ctx, time, vec![], &mut state, true, &clips);
        assert_eq!(outcome, PickFootageOutcome::default());

        state.fail("Practice clips are not available in this build.");
        time += 0.05;
        let (outcome, _) = run_frame(&ctx, time, vec![], &mut state, true, &clips);
        assert_eq!(outcome, PickFootageOutcome::default());
    }

    #[test]
    fn pick_buttons_respond_to_synthetic_pointer_clicks() {
        let clips = list_samples(Path::new(SHIPPED_SAMPLES_DIR));
        let mut state = PracticePickState::default();
        let ctx = egui::Context::default();
        let mut time = 0.0;

        // Practice card click.
        let outcome = click_button(&ctx, &mut time, &mut state, true, &clips, |rects| {
            rects.practice
        });
        assert_eq!(
            outcome,
            PickFootageOutcome {
                practice_requested: true,
                ..Default::default()
            }
        );

        // Own-clip card click.
        let outcome = click_button(&ctx, &mut time, &mut state, true, &clips, |rects| rects.own);
        assert_eq!(
            outcome,
            PickFootageOutcome {
                own_requested: true,
                ..Default::default()
            }
        );

        // Back to the lesson list.
        let outcome = click_button(&ctx, &mut time, &mut state, true, &clips, |rects| rects.back);
        assert_eq!(
            outcome,
            PickFootageOutcome {
                back_requested: true,
                ..Default::default()
            }
        );

        // Missing pack: the own card still works and no practice button exists.
        let own_only_ctx = egui::Context::default();
        let mut own_only_time = 0.0;
        let outcome = click_button(
            &own_only_ctx,
            &mut own_only_time,
            &mut state,
            false,
            &[],
            |rects| rects.own,
        );
        assert!(outcome.own_requested);
        let (_, rects) = run_frame(
            &own_only_ctx,
            own_only_time + 0.05,
            vec![],
            &mut state,
            false,
            &[],
        );
        assert!(rects.practice.is_none());

        // Busy locks both cards and the back button: clicks do nothing.
        let busy_ctx = egui::Context::default();
        let mut busy_time = 0.0;
        let mut busy_state = PracticePickState::default();
        busy_state.begin(PickChoice::Practice);
        busy_state.progress = Some(PracticeProgress {
            stage: "Adding practice-aurora.mp4".to_string(),
            done: 1,
            total: 4,
        });
        type PickFn = fn(&PickFootageRects) -> Option<egui::Rect>;
        for pick in [
            (|rects: &PickFootageRects| rects.practice) as PickFn,
            (|rects: &PickFootageRects| rects.own) as PickFn,
            (|rects: &PickFootageRects| rects.back) as PickFn,
        ] {
            let outcome = click_button(
                &busy_ctx,
                &mut busy_time,
                &mut busy_state,
                true,
                &clips,
                pick,
            );
            assert_eq!(outcome, PickFootageOutcome::default());
        }
        assert_eq!(busy_state.busy, Some(PickChoice::Practice));
    }
}
