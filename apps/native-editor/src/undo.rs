//! Undo/redo command stack for the native editor.
//!
//! # API design decision
//!
//! [`Undoable`] deliberately takes no state argument:
//! `undo(&mut self)` / `redo(&mut self)` / `label(&self) -> &str`.
//! That is what lets [`CommandStack`] hold heterogeneous commands as
//! `Vec<Box<dyn Undoable>>` — but it also means a command cannot borrow
//! the timeline (`&mut Vec<Clip>` would put a lifetime on the trait
//! object and make every command non-`'static`).
//!
//! Chosen design (closure-free, lifetime-free):
//!
//! - A command does not borrow the clips; it owns a clone of a shared
//!   handle, [`SharedClips<C>`] = `Rc<RefCell<Vec<C>>>`. The caller keeps
//!   its own clone to read/mutate the same vector, and the command
//!   mutates it through interior mutability during undo/redo. `Rc` is
//!   sufficient because the native editor runs its UI state on one
//!   thread (egui); consequently `CommandStack` is `!Send`, like other
//!   UI-owned state in this crate.
//! - How to mutate a `C` is supplied as a plain function pointer,
//!   [`ApplyMoveFn<C>`] = `fn(&mut Vec<C>, &str, f64)`, stored by value.
//!   No boxed closures capturing state, so commands stay `'static` and
//!   object-safe. [`MoveClipCommand`] is generic over the clip type `C`:
//!   `with_apply` takes any `C` plus its apply fn, and the specialized
//!   `MoveClipCommand::<Clip>::new` wires up [`apply_clip_move`] for the
//!   demo [`Clip`] type defined below (the stand-in for the future real
//!   timeline clip type in this crate).
//! - [`CommandStack::execute`] calls `redo()` once to apply the command
//!   for the first time ("redo" = "apply / re-apply"), then pushes it on
//!   the undo stack, clears the redo stack, and evicts the oldest undo
//!   entries while over capacity (default [`DEFAULT_CAPACITY`] = 200).
//!   Callers therefore do NOT pre-apply the mutation themselves:
//!
//!   ```text
//!   let clips = SharedClips::from(vec![Clip::new("c1", 0.0)]);
//!   let mut stack = CommandStack::new();
//!   stack.execute(Box::new(MoveClipCommand::new(clips, "c1", 0.0, 10.0)));
//!   // clip "c1" now starts at 10.0; stack.undo() restores 0.0.
//!   ```

use std::cell::RefCell;
use std::rc::Rc;

/// A reversible mutation. `redo` must apply (or re-apply) the change and
/// `undo` must restore the exact prior state; both should be idempotent
/// absolute assignments rather than relative deltas where possible, so
/// they stay correct even if the target was touched in between.
pub trait Undoable {
    /// Revert the change.
    fn undo(&mut self);
    /// Apply (or re-apply) the change.
    fn redo(&mut self);
    /// Short human-readable label, e.g. for an Edit-menu entry.
    fn label(&self) -> &str;
}

/// Default maximum number of entries retained on the undo stack. The
/// oldest entries beyond the cap are dropped and can no longer be undone.
pub const DEFAULT_CAPACITY: usize = 200;

/// Shared handle to a clip vector, owned jointly by the caller (which
/// renders/edits the timeline) and any [`MoveClipCommand`] targeting it.
pub type SharedClips<C> = Rc<RefCell<Vec<C>>>;

/// Applies `start` (seconds) to the clip with `clip_id` in `clips`.
/// A plain `fn` pointer (not a closure) so commands stay closure-free.
pub type ApplyMoveFn<C> = fn(&mut Vec<C>, &str, f64);

/// Undo/redo history. `undo` holds applied commands (most recent last);
/// `redo` holds undone commands (most recently undone last).
pub struct CommandStack {
    undo: Vec<Box<dyn Undoable>>,
    redo: Vec<Box<dyn Undoable>>,
    capacity: usize,
}

impl CommandStack {
    /// Empty stack retaining at most [`DEFAULT_CAPACITY`] undo entries.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CAPACITY)
    }

    /// Empty stack retaining at most `capacity` undo entries. A capacity
    /// of 0 disables retention: `execute` still applies the command, but
    /// it is immediately evicted and can never be undone.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            capacity,
        }
    }

    /// Apply `cmd` (via its `redo`), push it onto the undo stack, clear
    /// the redo stack (a new branch invalidates the undone future), and
    /// drop the oldest undo entries beyond capacity.
    pub fn execute(&mut self, mut cmd: Box<dyn Undoable>) {
        cmd.redo();
        self.redo.clear();
        self.undo.push(cmd);
        self.trim_undo();
    }

    /// Undo the most recent command and move it to the redo stack.
    /// Returns `false` (a no-op) when there is nothing to undo.
    pub fn undo(&mut self) -> bool {
        let Some(mut cmd) = self.undo.pop() else {
            return false;
        };
        cmd.undo();
        self.redo.push(cmd);
        true
    }

    /// Re-apply the most recently undone command and move it back to the
    /// undo stack. Returns `false` (a no-op) when there is nothing to redo.
    pub fn redo(&mut self) -> bool {
        let Some(mut cmd) = self.redo.pop() else {
            return false;
        };
        cmd.redo();
        self.undo.push(cmd);
        self.trim_undo();
        true
    }

    /// Whether [`undo`](Self::undo) would do something.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Whether [`redo`](Self::redo) would do something.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Drop all undo/redo history without reverting any applied changes.
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// Number of commands currently undoable.
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    /// Number of commands currently redoable.
    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    /// Maximum undo entries retained (see [`DEFAULT_CAPACITY`]).
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Label of the command [`undo`](Self::undo) would revert next.
    pub fn peek_undo_label(&self) -> Option<&str> {
        self.undo.last().map(|cmd| cmd.label())
    }

    /// Label of the command [`redo`](Self::redo) would re-apply next.
    pub fn peek_redo_label(&self) -> Option<&str> {
        self.redo.last().map(|cmd| cmd.label())
    }

    /// Evict the oldest undo entries (front of the vec) beyond capacity.
    fn trim_undo(&mut self) {
        while self.undo.len() > self.capacity {
            self.undo.remove(0);
        }
    }
}

impl Default for CommandStack {
    fn default() -> Self {
        Self::new()
    }
}

/// Minimal clip type used by [`MoveClipCommand`] in this crate until the
/// real timeline clip type lands natively. `start` is in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub id: String,
    pub start: f64,
}

impl Clip {
    pub fn new(id: impl Into<String>, start: f64) -> Self {
        Self {
            id: id.into(),
            start,
        }
    }
}

/// [`ApplyMoveFn`] for [`Clip`]: set `start` on the clip with `clip_id`.
/// A missing id is a no-op (e.g. the clip was deleted after the move).
pub fn apply_clip_move(clips: &mut Vec<Clip>, clip_id: &str, start: f64) {
    if let Some(clip) = clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.start = start;
    }
}

/// Moves one clip from `from_start` to `to_start` (seconds) in a shared
/// clip vector. Owns before/after values plus a clone of the shared
/// handle and an apply fn pointer — no borrowed state, no closures.
///
/// `undo` sets the clip back to `from_start`; `redo` sets it to
/// `to_start`. Because both are absolute assignments (and a missing clip
/// is a no-op), undo/redo stay safe if the clip was edited or deleted
/// in between.
pub struct MoveClipCommand<C> {
    pub clip_id: String,
    pub from_start: f64,
    pub to_start: f64,
    clips: SharedClips<C>,
    apply: ApplyMoveFn<C>,
    label: String,
}

impl<C> MoveClipCommand<C> {
    /// Command over `clips` using a custom `apply` fn for clip type `C`
    /// (for any future real timeline clip type, or other clip-like items).
    ///
    /// The apply fn receives the locked vector; it must not access the
    /// same [`SharedClips`] handle re-entrantly (that would panic on the
    /// `RefCell` borrow).
    pub fn with_apply(
        clips: SharedClips<C>,
        clip_id: impl Into<String>,
        from_start: f64,
        to_start: f64,
        apply: ApplyMoveFn<C>,
    ) -> Self {
        let clip_id = clip_id.into();
        let label = format!("Move clip {clip_id}");
        Self {
            clip_id,
            from_start,
            to_start,
            clips,
            apply,
            label,
        }
    }

    /// The shared clip vector this command mutates.
    pub fn clips(&self) -> &SharedClips<C> {
        &self.clips
    }

    fn set_start(&self, start: f64) {
        (self.apply)(&mut self.clips.borrow_mut(), &self.clip_id, start);
    }
}

impl<C> Undoable for MoveClipCommand<C> {
    fn undo(&mut self) {
        self.set_start(self.from_start);
    }

    fn redo(&mut self) {
        self.set_start(self.to_start);
    }

    fn label(&self) -> &str {
        &self.label
    }
}

impl MoveClipCommand<Clip> {
    /// Move clip `clip_id` in `clips` from `from_start` to `to_start`,
    /// using [`apply_clip_move`].
    pub fn new(
        clips: SharedClips<Clip>,
        clip_id: impl Into<String>,
        from_start: f64,
        to_start: f64,
    ) -> Self {
        Self::with_apply(clips, clip_id, from_start, to_start, apply_clip_move)
    }
}

/// Convenience alias for the common demo-clip instantiation.
pub type ClipMoveCommand = MoveClipCommand<Clip>;

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_clips() -> SharedClips<Clip> {
        Rc::new(RefCell::new(vec![
            Clip::new("c1", 0.0),
            Clip::new("c2", 100.0),
        ]))
    }

    fn start_of(clips: &SharedClips<Clip>, id: &str) -> f64 {
        clips
            .borrow()
            .iter()
            .find(|clip| clip.id == id)
            .map(|clip| clip.start)
            .unwrap_or(f64::NAN)
    }

    fn move_c1(clips: &SharedClips<Clip>, from: f64, to: f64) -> Box<dyn Undoable> {
        Box::new(MoveClipCommand::new(clips.clone(), "c1", from, to))
    }

    #[test]
    fn execute_undo_redo_sequence() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        assert!(!stack.can_undo() && !stack.can_redo());

        // execute applies the move (redo) and records it for undo.
        stack.execute(move_c1(&clips, 0.0, 10.0));
        assert_eq!(start_of(&clips, "c1"), 10.0);
        assert_eq!(start_of(&clips, "c2"), 100.0, "other clips untouched");
        assert!(stack.can_undo() && !stack.can_redo());
        assert_eq!(stack.peek_undo_label(), Some("Move clip c1"));

        stack.execute(move_c1(&clips, 10.0, 20.0));
        assert_eq!(start_of(&clips, "c1"), 20.0);

        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 10.0);
        assert!(stack.can_redo());
        assert_eq!(stack.peek_redo_label(), Some("Move clip c1"));

        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 0.0);
        assert!(!stack.can_undo());
        assert!(!stack.undo(), "undo on empty history is a no-op");
        assert_eq!(start_of(&clips, "c1"), 0.0);

        assert!(stack.redo());
        assert_eq!(start_of(&clips, "c1"), 10.0);
        assert!(stack.redo());
        assert_eq!(start_of(&clips, "c1"), 20.0);
        assert!(!stack.can_redo());
        assert!(!stack.redo(), "redo with nothing undone is a no-op");
        assert_eq!(start_of(&clips, "c1"), 20.0);
    }

    #[test]
    fn redo_cleared_on_new_execute() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();

        stack.execute(move_c1(&clips, 0.0, 10.0));
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 0.0);
        assert!(stack.can_redo());

        // A fresh edit branches history: the undone move is forgotten.
        stack.execute(move_c1(&clips, 0.0, 5.0));
        assert_eq!(start_of(&clips, "c1"), 5.0);
        assert!(!stack.can_redo());
        assert_eq!(stack.redo_len(), 0);
        assert!(!stack.redo());
        assert_eq!(start_of(&clips, "c1"), 5.0, "stale redo must not re-apply");

        // The new branch is itself undoable/redoable.
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 0.0);
        assert!(stack.redo());
        assert_eq!(start_of(&clips, "c1"), 5.0);
    }

    #[test]
    fn cap_evicts_oldest_default_200() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        assert_eq!(stack.capacity(), DEFAULT_CAPACITY);
        assert_eq!(DEFAULT_CAPACITY, 200);

        // 201 moves of +1s each: 0->1, 1->2, ..., 200->201.
        for i in 1..=201 {
            stack.execute(move_c1(&clips, (i - 1) as f64, i as f64));
        }
        assert_eq!(start_of(&clips, "c1"), 201.0);
        assert_eq!(stack.undo_len(), 200, "oldest entry must be evicted");

        // Undo everything retained: we land on 1.0 (the from_start of the
        // oldest retained command, #2), never on 0.0 — command #1 is gone.
        while stack.undo() {}
        assert_eq!(start_of(&clips, "c1"), 1.0);
        assert!(!stack.can_undo());

        // Redo walks back over the retained commands only.
        assert!(stack.redo());
        assert_eq!(start_of(&clips, "c1"), 2.0);
    }

    #[test]
    fn cap_evicts_oldest_with_small_capacity() {
        let clips = demo_clips();
        let mut stack = CommandStack::with_capacity(3);
        for i in 1..=5 {
            stack.execute(move_c1(&clips, (i - 1) as f64, i as f64));
        }
        assert_eq!(stack.undo_len(), 3);
        while stack.undo() {}
        // Retained commands are #3..#5; oldest retained from_start is 2.0.
        assert_eq!(start_of(&clips, "c1"), 2.0);
    }

    #[test]
    fn empty_stack_and_clear_are_safe() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        assert!(!stack.undo() && !stack.redo());
        assert_eq!(stack.peek_undo_label(), None);
        assert_eq!(stack.peek_redo_label(), None);

        stack.execute(move_c1(&clips, 0.0, 10.0));
        assert!(stack.undo());
        stack.clear();
        assert!(!stack.can_undo() && !stack.can_redo());
        assert_eq!(stack.undo_len() + stack.redo_len(), 0);
        // clear() drops history without reverting the applied state.
        assert_eq!(start_of(&clips, "c1"), 0.0);
    }

    #[test]
    fn move_command_direct_undo_redo_and_missing_clip() {
        let clips = demo_clips();
        let mut cmd = MoveClipCommand::new(clips.clone(), "c1", 0.0, 7.5);
        assert_eq!(cmd.label(), "Move clip c1");
        cmd.redo();
        assert_eq!(start_of(&clips, "c1"), 7.5);
        cmd.undo();
        assert_eq!(start_of(&clips, "c1"), 0.0);

        // A command for a clip that does not exist is a harmless no-op.
        let mut ghost = MoveClipCommand::new(clips.clone(), "ghost", 0.0, 9.0);
        ghost.redo();
        ghost.undo();
        assert_eq!(start_of(&clips, "c1"), 0.0);
        assert_eq!(start_of(&clips, "c2"), 100.0);
    }

    #[test]
    fn generic_with_apply_supports_custom_clip_type() {
        // A different clip-like item proves the fn-pointer decoupling:
        // only the data + apply fn differ, the command/stack are reused.
        #[derive(Debug)]
        struct Marker {
            name: String,
            pos: f64,
        }
        fn apply_marker(markers: &mut Vec<Marker>, name: &str, start: f64) {
            if let Some(marker) = markers.iter_mut().find(|m| m.name == name) {
                marker.pos = start;
            }
        }

        let markers: SharedClips<Marker> = Rc::new(RefCell::new(vec![Marker {
            name: "m1".to_string(),
            pos: 3.0,
        }]));
        let mut stack = CommandStack::new();
        stack.execute(Box::new(MoveClipCommand::with_apply(
            markers.clone(),
            "m1",
            3.0,
            42.0,
            apply_marker,
        )));
        assert_eq!(markers.borrow()[0].pos, 42.0);
        assert!(stack.undo());
        assert_eq!(markers.borrow()[0].pos, 3.0);
        assert!(stack.redo());
        assert_eq!(markers.borrow()[0].pos, 42.0);
    }
}
