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
//!   [`ApplyMoveFn<C>`] = `fn(&mut Vec<C>, &str, f64, usize)`
//!   `(clips, clip_id, start_sec, track)`, stored by value.
//!   No boxed closures capturing state, so commands stay `'static` and
//!   object-safe. [`MoveClipCommand`] is generic over the clip type `C`:
//!   `with_apply` takes any `C` plus its apply fn, and the specialized
//!   `MoveClipCommand::<Clip>::new` wires up [`apply_clip_move`] for the
//!   demo [`Clip`] type defined below (the stand-in for the future real
//!   timeline clip type in this crate).
//! - [`CommandStack::execute`] calls `redo()` once to apply the command
//!   for the first time ("redo" = "apply / re-apply"), then pushes it on
//!   the undo stack, clears the redo stack, and evicts the oldest undo
//!   entries while over the history cap (default
//!   [`DEFAULT_MAX_HISTORY`] = 200; a cap of 0 means unbounded — see
//!   [`CommandStack::with_capacity`]). A [`CompoundCommand`] counts as
//!   ONE history entry regardless of how many children it groups.
//!   Callers therefore do NOT pre-apply the mutation themselves:
//!
//!   ```text
//!   let clips = SharedClips::from(vec![Clip::new("c1", 0.0)]);
//!   let mut stack = CommandStack::new();
//!   stack.execute(Box::new(MoveClipCommand::new(clips, "c1", 0.0, 10.0, 0, 0)));
//!   // clip "c1" now starts at 10.0; stack.undo() restores 0.0.
//!   ```
//! - Grouping: [`CompoundCommand`] (built directly, via [`compound`], or
//!   with the [`CommandGroup`] builder) treats several commands as one
//!   stack entry: `redo` applies children in order, `undo` reverses them
//!   in reverse order, and `label` is the group's own label. Because
//!   [`Undoable::redo`] is infallible, a child that can fail midway
//!   overrides [`Undoable::redo_checked`]; [`CompoundCommand::execute`]
//!   then rolls back the already-applied prefix and returns the error.
//! - Whole-list snapshots: [`SnapshotCommand<T>`] mirrors
//!   [`MoveClipCommand`] for operations recorded as complete
//!   before/after `Vec<T>` snapshots (e.g. recording a finished trim
//!   drag, or a bulk edit, on release). It stores clones of both
//!   lists and applies them via [`ApplySnapshotFn`] (default
//!   [`replace_all`]); see its docs for when to prefer it over the
//!   fine-grained [`MoveClipCommand`].
//! - Targeted trim: [`TrimClipCommand`] mirrors [`MoveClipCommand`] for
//!   one clip's `(start, duration)` pair (index-based apply fn, see
//!   [`ApplyTrimFn`]); prefer it over a whole-list [`SnapshotCommand`]
//!   when only one clip's trim should be undone.
//! - Clip markers: [`ClipMarkersSnapshotCommand`] is the targeted
//!   counterpart for one typed clip's whole `markers` list
//!   (absent-on-clear), over a shared [`model::ProjectFile`] handle.
//! - Media (master-clip) markers: [`MediaMarkersSnapshotCommand`] is
//!   the media analogue, addressing one `media_library` item by id
//!   and writing its whole `markers` list (absent-on-clear), over
//!   the same shared-handle + `touched` pattern.
//! - Single-clip mirror sync: [`sync_clip_from_timeline`] clones one
//!   index from the live clip list into an undo mirror (O(1 clip),
//!   OOB-guarded) for panel edits, instead of a whole-vector sync.
//!   [`MoveClipCommand::moved_clip_index`] parses the positional index
//!   the timeline app encodes in `clip_id`, so undo/redo restore can
//!   target the one moved clip (see [`CommandStack::peek_undo_moved_clip_index`]).
//! - History panel (T1657, MIGRATION 3.4.15 partial): [`CommandStack::history_entries`]
//!   projects both stacks into one chronological list of [`HistoryEntry`]s
//!   (applied undo entries oldest-first, then redoable entries in the
//!   order `redo` would re-apply them) with the cursor — the number of
//!   applied entries, i.e. `undo_len` — marking the current entry.
//!   [`CommandStack::jump_to_history_index`] / [`CommandStack::jump_to`]
//!   move that cursor by repeated `undo`/`redo` (commands apply
//!   themselves via their shared handle, so no clips argument exists;
//!   see their docs). The egui list rendering it is
//!   `timeline_ops::render_history_panel`; mounting it is a follow-up.
//! - Named versions (MIGRATION 3.4.15 remainder): [`HistoryVersion`]
//!   snapshots taken by [`CommandStack::take_version`] and restored by
//!   [`CommandStack::restore_version`] as a [`SnapshotCommand`] through
//!   [`CommandStack::execute`], so undoing a restore returns to the
//!   pre-restore list. The stack stores no versions — callers keep
//!   them app-side in [`NamedVersions`] (the storage container whose
//!   `take`/`restore` delegate to those two methods; see its docs for
//!   the app-field + UI follow-up) or a bare `Vec<HistoryVersion<_>>`
//!   (see the storage/restore snippet in `restore_version`'s docs).

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::model;

/// A reversible mutation. `redo` must apply (or re-apply) the change and
/// `undo` must restore the exact prior state; both should be idempotent
/// absolute assignments rather than relative deltas where possible, so
/// they stay correct even if the target was touched in between.
pub trait Undoable {
    /// Revert the change.
    fn undo(&mut self);
    /// Apply (or re-apply) the change.
    fn redo(&mut self);

    /// Fallible form of [`redo`](Self::redo): apply (or re-apply), or
    /// report why not. The default delegates to `redo` and returns `Ok`,
    /// so infallible commands need not override it. Override only when
    /// applying can fail part-way; on `Err` the command must clean up
    /// any partial application itself (a [`CompoundCommand`] rolls back
    /// the siblings applied *before* the failing one, not the failing
    /// one). [`CommandStack`] only ever calls `redo`, so this hook is
    /// exercised by [`CompoundCommand::execute`]'s checked path.
    fn redo_checked(&mut self) -> Result<(), String> {
        self.redo();
        Ok(())
    }

    /// Positional index of the single clip this command moves, when it
    /// is addressable by position (T1251 / PERF-FIX-PLAN §3.3.2 Phase
    /// 4b). The default is `None`: callers must fall back to a wholesale
    /// restore. Only [`MoveClipCommand`] overrides this today, by
    /// parsing its `clip_id` (the timeline app records the decimal clip
    /// index there; see `apply_timeline_move` in `app.rs`).
    /// [`CompoundCommand`] inherits `None` even if all its children are
    /// moves (conservative: a compound may move several clips), as do
    /// [`SnapshotCommand`] and [`TrimClipCommand`] (a trim restore
    /// needs start *and* duration, not start alone).
    fn moved_clip_index(&self) -> Option<usize> {
        None
    }

    /// Short human-readable label, e.g. for an Edit-menu entry.
    fn label(&self) -> &str;
}

/// Default maximum number of entries retained on the undo stack. The
/// oldest entries beyond the cap are dropped and can no longer be undone.
/// A [`CompoundCommand`] counts as one entry. The value `0` is not the
/// default: as a configured cap it means "unbounded" (see
/// [`CommandStack::with_capacity`]), it never means a default of 0.
pub const DEFAULT_MAX_HISTORY: usize = 200;

/// Backwards-compatible alias for [`DEFAULT_MAX_HISTORY`], retained for
/// callers written against the former `capacity` naming of the same cap.
pub const DEFAULT_CAPACITY: usize = DEFAULT_MAX_HISTORY;

/// Shared handle to a clip vector, owned jointly by the caller (which
/// renders/edits the timeline) and any [`MoveClipCommand`] targeting it.
pub type SharedClips<C> = Rc<RefCell<Vec<C>>>;

/// Applies `start_sec` (seconds) and `track` to the clip with
/// `clip_id` in `clips`. Argument order is
/// `(clips, clip_id, start_sec, track)`; both values are absolute
/// assignments (the apply fn sets the clip's start to `start_sec`
/// and its track to `track`), mirroring `undo`/`redo` semantics.
/// A plain `fn` pointer (not a closure) so commands stay closure-free.
pub type ApplyMoveFn<C> = fn(&mut Vec<C>, &str, f64, usize);

/// Applies a whole-vector snapshot to a live vector: makes `target`
/// reflect `snapshot` (the default does this by wholesale
/// replacement — see [`replace_all`]). A plain `fn` pointer (not a
/// closure) so [`SnapshotCommand`] stays closure-free, exactly like
/// [`ApplyMoveFn`] for [`MoveClipCommand`].
///
/// `ptr_arg` note: this alias intentionally mirrors [`ApplyMoveFn`]'s
/// `&mut Vec` parameter instead of using a slice type alone. The
/// target must be a `&mut Vec<T>` because applying a snapshot can
/// change the vector's length (clear + extend), which `&mut [T]`
/// cannot do; and diverging from `ApplyMoveFn` just for the new alias
/// would split one pattern into two. Any `clippy::ptr_arg`-driven
/// cleanup of these fn-pointer aliases is therefore deferred as a
/// joint change to both aliases (with their call sites), not a fix
/// applied to `ApplySnapshotFn` in isolation.
pub type ApplySnapshotFn<T> = fn(&mut Vec<T>, &[T]);

/// Applies a trim to the clip at `clip_index` in `clips`: set that
/// clip's start to `start` and its duration to `duration` (both
/// seconds). Argument order is `(clips, clip_index, start, duration)`.
/// A plain `fn` pointer (not a closure) so [`TrimClipCommand`] stays
/// closure-free, exactly like [`ApplyMoveFn`] for [`MoveClipCommand`].
///
/// Contract for implementations: an out-of-range `clip_index` (or any
/// other inapplicable target) must be a no-op, never a panic — see the
/// index-staleness caveat on [`TrimClipCommand`]. Sanitising the
/// values (e.g. clamping a negative/non-finite `start`, or a
/// non-positive `duration`) is likewise the apply fn's job, mirroring
/// `apply_timeline_move` in `app.rs`; the command stores the recorded
/// `f32`s verbatim.
pub type ApplyTrimFn<T> = fn(&mut Vec<T>, usize, f32, f32);

/// One row of the combined undo/redo history projected by
/// [`CommandStack::history_entries`] for a history panel (T1657).
///
/// `index` is the entry's 0-based position in that combined,
/// chronological list: applied (undo-stack) entries first, oldest to
/// newest, then redoable (redo-stack) entries in the order `redo`
/// would re-apply them (oldest future first). It is the argument
/// [`CommandStack::jump_to_history_index`] accepts: jumping to an entry
/// lands on the state immediately *after* that entry was applied, so
/// the current entry's index is `undo_len - 1` and jumping to it is a
/// no-op. (The pre-first-entry cursor position `0` applied entries —
/// "before everything" — has no entry; reach it with
/// [`CommandStack::jump_to`] `(0)`.)
///
/// `is_current` is set on exactly the last applied entry
/// (`index + 1 == undo_len`) when the undo stack is non-empty, and on
/// no entry when it is empty (cursor before the first entry) or the
/// history is empty. Entries after the current one — or every entry
/// when none is current — are the redoable future; that derivation is
/// left to renderers (e.g. `timeline_ops::render_history_panel` dims
/// them) rather than stored as a fourth field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    /// [`Undoable::label`] of the command this entry records (a
    /// [`CompoundCommand`] contributes its group label, as one entry).
    pub label: String,
    /// Whether this entry is the most recently applied one (see the
    /// type docs for the empty-undo-stack case).
    pub is_current: bool,
    /// 0-based position in the combined `history_entries` list.
    pub index: usize,
}

/// A named, timestamped snapshot of a whole clip list (MIGRATION 3.4.15
/// remainder), taken with [`CommandStack::take_version`] and restored
/// with [`CommandStack::restore_version`].
///
/// The version owns a clone of the clips at take time, so later edits
/// to the live list never leak into it (and restoring never aliases
/// it). `created_unix_secs` is stored verbatim from the caller's
/// `now_unix` argument — no validation or conversion happens here, so
/// callers own clock semantics (and tests can pin exact values).
///
/// Versions are deliberately NOT stored on [`CommandStack`]: the stack
/// neither retains nor lists them. The caller keeps them app-side,
/// typically in a [`NamedVersions`] container (or a bare
/// `Vec<HistoryVersion<…>>`) in editor state alongside the stack, and
/// lists/renders that storage directly (see [`NamedVersions`] and the
/// app-side snippet in [`CommandStack::restore_version`]'s docs).
/// Generic over the clip type `C` like [`SnapshotCommand`], with no
/// trait bound on the struct itself beyond what cloning/comparing needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryVersion<C> {
    /// Caller-supplied name. [`CommandStack::take_version`] stores it
    /// trimmed of surrounding whitespace and rejects empty-after-trim
    /// names; direct/manual construction stores it verbatim.
    pub name: String,
    /// Creation time in Unix seconds, stored verbatim (see type docs).
    pub created_unix_secs: i64,
    /// Whole clip list cloned at take time.
    pub clips: Vec<C>,
}

/// App-side storage for named [`HistoryVersion`] snapshots (T1999,
/// building on T1708's `take_version`/`restore_version`): owns the
/// versions in take order behind a private field, so callers store one
/// `NamedVersions<…>` in editor state instead of handling a bare
/// `Vec<HistoryVersion<…>>` (and its index bookkeeping) themselves.
///
/// The container is deliberately NOT part of [`CommandStack`] (see
/// [`HistoryVersion`]): [`take`](Self::take) delegates to the pure
/// `&self` [`CommandStack::take_version`] and [`restore`](Self::restore)
/// delegates to [`CommandStack::restore_version`], so the stack still
/// retains no versions — this type is the caller-side store those two
/// methods' docs sketch (`versions.push(...)` there becomes
/// [`take`](Self::take) here, which also returns the new index).
///
/// Indices are positions in take order: [`take`](Self::take) returns
/// the index it appended at, and [`get`](Self::get) /
/// [`restore`](Self::restore) / [`remove`](Self::remove) address that
/// same order. [`remove`](Self::remove) shifts every later version
/// down by one (plain `Vec` removal), so a cached index is only valid
/// until the next removal — re-read it via
/// [`list_names`](Self::list_names) / [`get`](Self::get) rather than
/// caching across mutations. Generic over the clip type `C` with no
/// bound on the struct itself; the `Clone` / `Clone + 'static` bounds
/// live on the delegating methods, mirroring the methods they wrap.
///
/// # App field + UI follow-up (documented, not in this wave)
///
/// This wave is confined to `undo.rs`; mounting the container in the
/// editor is the follow-up. Sketch (app state gets a field next to the
/// stack and the undo mirror, and the versions UI drives it):
///
/// ```text
/// // App state:  named_versions: NamedVersions<TimelineClip>,
/// // Take (name input + button; `now_unix` from the app clock):
/// //   named_versions.take(&stack, name, &mirror.borrow(), now_unix)?;
/// //   // mirror.borrow() clones inside take_version; the created
/// //   // version is at the returned index, listed via
/// //   // list_names() / get(i) (name + created_unix_secs).
/// // Restore (row button): restore into the mirror, then copy the
/// // mirror back to the live list exactly as after undo/redo:
/// //   if named_versions.restore(&mut stack, i, &mirror) {
/// //       timeline_clips = mirror.borrow().clone();
/// //   }
/// // Delete (row button): named_versions.remove(i);
/// ```
///
/// Until that lands, the container is exercised headlessly by the
/// `named_versions_*` tests in this module.
pub struct NamedVersions<C> {
    versions: Vec<HistoryVersion<C>>,
}

impl<C: std::fmt::Debug> std::fmt::Debug for NamedVersions<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NamedVersions")
            .field("versions", &self.versions)
            .finish()
    }
}

impl<C> NamedVersions<C> {
    /// Empty container (see also the `Default` impl).
    pub fn new() -> Self {
        Self {
            versions: Vec::new(),
        }
    }

    /// Whether no version is stored.
    pub fn is_empty(&self) -> bool {
        self.versions.is_empty()
    }

    /// Number of stored versions (indices `0..len()` are in range).
    pub fn len(&self) -> usize {
        self.versions.len()
    }

    /// Stored version at `index` (take order), or `None` when `index`
    /// is out of range (including on an empty container). Read its
    /// `name` / `created_unix_secs` / `clips` fields directly.
    pub fn get(&self, index: usize) -> Option<&HistoryVersion<C>> {
        self.versions.get(index)
    }

    /// Names of every stored version in storage (take) order, cloned.
    /// Names are the trimmed forms stored by
    /// [`CommandStack::take_version`] (see [`take`](Self::take)).
    pub fn list_names(&self) -> Vec<String> {
        self.versions
            .iter()
            .map(|version| version.name.clone())
            .collect()
    }

    /// Drop the version at `index`, shifting later versions down by
    /// one (see the type docs on index validity). Storage only: the
    /// stack, its history, and any clip list are untouched. Returns
    /// `false`, removing nothing, when `index` is out of range
    /// (including on an empty container).
    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.versions.len() {
            return false;
        }
        self.versions.remove(index);
        true
    }
}

impl<C> Default for NamedVersions<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: Clone> NamedVersions<C> {
    /// Take a named version of `clips` at `now_unix` (Unix seconds) and
    /// store it, returning its index (the position [`get`](Self::get) /
    /// [`restore`](Self::restore) / [`remove`](Self::remove) then use).
    ///
    /// Delegates construction to [`CommandStack::take_version`] — the
    /// pure `&self` generic method (it needs nothing from the stack,
    /// records no history, and leaves any pending redo branch intact):
    /// the name is trimmed, an empty-after-trim name is an `Err`, and
    /// `clips` is cloned into the version. Only on success is the
    /// version pushed, so a failed take (`Err` propagated verbatim)
    /// stores nothing and leaves the container untouched.
    pub fn take(
        &mut self,
        stack: &CommandStack,
        name: &str,
        clips: &[C],
        now_unix: i64,
    ) -> Result<usize, String> {
        let version = stack.take_version(name, clips, now_unix)?;
        let index = self.versions.len();
        self.versions.push(version);
        Ok(index)
    }
}

impl<C: Clone + 'static> NamedVersions<C> {
    /// Restore the version at `index` into the shared clip list
    /// `clips`, recording the restore on `stack` so it can itself be
    /// undone (see [`CommandStack::restore_version`] for the full
    /// semantics: one `Restore version {name}` entry via
    /// [`CommandStack::execute`], redo branch cleared, `undo` returns
    /// to the exact pre-restore list). The stored version is never
    /// mutated (`&self`).
    ///
    /// Returns `false` — leaving the stack (both histories), `clips`,
    /// and this container completely untouched, with no entry recorded
    /// — when `index` is out of range (including on an empty
    /// container); the range check runs before any delegation, so an
    /// out-of-range restore cannot even clear a pending redo branch.
    /// Callers whose live list is a plain `Vec` copy the mirror back
    /// after a successful restore, as with undo/redo (see
    /// [`CommandStack::restore_version`]).
    pub fn restore(
        &self,
        stack: &mut CommandStack,
        index: usize,
        clips: &SharedClips<C>,
    ) -> bool {
        match self.get(index) {
            Some(version) => stack.restore_version(version, clips),
            None => false,
        }
    }
}

/// On-disk JSON shape for [`NamedVersions`] persistence (T2075):
/// `{"versions":[{"name":…,"created_unix_secs":…,"clips":[…]}]}`.
/// Private DTO so the container itself needs no serde derives; the
/// derive adds the `C: Serialize` / `C: Deserialize` bounds at this
/// site (via [`HistoryVersion`]'s derives).
#[derive(Serialize, Deserialize)]
struct NamedVersionsFile<C> {
    versions: Vec<HistoryVersion<C>>,
}

impl<C: Clone + Serialize + DeserializeOwned> NamedVersions<C> {
    /// Serialize all stored versions as pretty JSON of the shape
    /// `{"versions":[{"name":…,"created_unix_secs":…,"clips":[…]}]}`
    /// (see `NamedVersionsFile`). An empty container serializes as
    /// `{"versions":[]}`. Inverse of [`from_json`](Self::from_json).
    ///
    /// Available only when `C: Clone + Serialize + DeserializeOwned`;
    /// note this propagation is by clip type, so e.g.
    /// `NamedVersions<TimelineClip>` gains persistence only once
    /// `TimelineClip` itself derives `Serialize`/`Deserialize`
    /// — the bounds are satisfied since T2585 (`TimelineClip` in
    /// `timeline.rs` now derives both, with a custom color adapter
    /// and `thumb` skipped).
    pub fn to_json(&self) -> Result<String, String> {
        let file = NamedVersionsFile {
            versions: self.versions.clone(),
        };
        serde_json::to_string_pretty(&file)
            .map_err(|e| format!("failed to serialize named versions: {e}"))
    }

    /// Parse a container from JSON in [`to_json`](Self::to_json)'s
    /// shape. Malformed JSON (or a wrong shape, e.g. a missing
    /// `versions` field) is an `Err` describing the parse failure;
    /// unknown keys are ignored by serde's default derive behaviour.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let file: NamedVersionsFile<C> = serde_json::from_str(text)
            .map_err(|e| format!("invalid named versions JSON: {e}"))?;
        Ok(Self {
            versions: file.versions,
        })
    }

    /// Save all stored versions to `path` as pretty JSON (see
    /// [`to_json`](Self::to_json)), atomically: the JSON goes to a
    /// sibling `.json.tmp` file (`path.with_extension("json.tmp")`)
    /// that is then renamed over the destination, with the Windows
    /// retry from `effects.rs::save_user_presets` (mirroring
    /// `settings.rs::Settings::save_to_path`) — on a failed rename the
    /// destination is removed best-effort and the rename retried once,
    /// and if that also fails the temp file is removed and the first
    /// error returned — so an interrupted save cannot leave a
    /// half-written file at `path`. Parent directories are created
    /// when missing (as in `save_user_presets`). IO and serialization
    /// failures are `Err`s describing `path`.
    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "failed to create directory for named versions at {}: {e}",
                        path.display()
                    )
                })?;
            }
        }
        let json = self.to_json().map_err(|e| {
            format!(
                "failed to serialize named versions for {}: {e}",
                path.display()
            )
        })?;
        // Atomic sibling-temp rename, mirroring
        // `effects.rs::save_user_presets` / `settings.rs::save_to_path`:
        // write a `.json.tmp` sibling, rename it over the destination,
        // and on a failed rename (Windows refuses to replace an
        // existing file) remove the destination best-effort and retry
        // once.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| {
            format!(
                "failed to write named versions to {}: {e}",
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
                            "failed to save named versions to {}: {first_error}",
                            path.display()
                        ))
                    }
                }
            }
        }
    }

    /// Load a container from `path` (see [`to_json`](Self::to_json)
    /// for the shape). A missing file is not an error: it yields an
    /// empty container (`Ok(Self::new())`), so first-run callers need
    /// no existence check. A malformed file, or any other IO failure,
    /// is an `Err` naming `path`. Inverse of
    /// [`save_to_path`](Self::save_to_path).
    pub fn load_from_path(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_json(&text).map_err(|e| {
                format!(
                    "failed to load named versions from {}: {e}",
                    path.display()
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::new()),
            Err(e) => Err(format!(
                "failed to read named versions from {}: {e}",
                path.display()
            )),
        }
    }
}

/// Undo/redo history. `undo` holds applied commands (most recent last);
/// `redo` holds undone commands (most recently undone last).
///
/// Both stacks are plain `Vec`s (see `trim_undo` for why the resulting
/// O(n) front-eviction is accepted). History is bounded by
/// `max_history`: [`new`](Self::new)/[`Default`] use
/// [`DEFAULT_MAX_HISTORY`], [`with_capacity`](Self::with_capacity)
/// configures it at construction, and
/// [`set_max_history`](Self::set_max_history) changes it in place.
pub struct CommandStack {
    undo: Vec<Box<dyn Undoable>>,
    redo: Vec<Box<dyn Undoable>>,
    max_history: usize,
}

impl CommandStack {
    /// Empty stack retaining at most [`DEFAULT_MAX_HISTORY`] undo entries.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_MAX_HISTORY)
    }

    /// Empty stack retaining at most `max_history` undo entries.
    ///
    /// `max_history == 0` means **unbounded**: entries are never evicted
    /// (the opt-out for callers that want to manage history lifetime
    /// themselves, e.g. via [`clear`](Self::clear)). This is a deliberate
    /// change from the former `capacity` semantics, where 0 retained
    /// nothing; no caller in this crate used `with_capacity(0)`.
    /// A [`CompoundCommand`] counts as one entry against the cap.
    pub fn with_capacity(max_history: usize) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            max_history,
        }
    }

    /// Apply `cmd` (via its `redo`), push it onto the undo stack, clear
    /// the redo stack (a new branch invalidates the undone future), and
    /// drop the oldest undo entries beyond `max_history` (no dropping
    /// when `max_history == 0`, i.e. unbounded). `cmd` counts as one
    /// entry even when it is a [`CompoundCommand`].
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
    ///
    /// Alias for [`clear_history`](Self::clear_history), retained for
    /// callers written against the shorter name.
    pub fn clear(&mut self) {
        self.clear_history();
    }

    /// Drop all undo/redo history without reverting any applied changes.
    ///
    /// The name mirrors `ShareState::clear_history` (T1876) in
    /// `share.rs`: both empty their history store and nothing else.
    /// Here that means only this stack's undo and redo vecs are
    /// emptied — no command is undone/redone, so the applied state
    /// survives. In particular the shared clips mirror
    /// ([`SharedClips`]) that commands mutate is NOT touched or
    /// resynced: a caller that clears history because of a
    /// structural edit (e.g. removing a clip, which shifts indices)
    /// must resync its mirror/live list itself, as the app's delete
    /// path already does (see the index-staleness caveat on
    /// [`TrimClipCommand`]).
    pub fn clear_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// Drop only the redo branch, preserving the undo stack and the
    /// applied state, and return how many redo entries were removed
    /// (`0` when there was nothing to redo).
    ///
    /// The field semantics match the name: `redo` holds undone
    /// commands (most recently undone last), so clearing it forgets
    /// the redoable future while every still-applied command stays
    /// undoable. Useful after a divergence the stack did not record
    /// via [`execute`](Self::execute) — which already clears redo
    /// implicitly — e.g. an unrecorded live edit that invalidates the
    /// undone future but not the applied past: the caller can drop
    /// that future explicitly without also losing undo history (use
    /// [`clear_history`](Self::clear_history) for both stacks).
    pub fn clear_redo_history(&mut self) -> usize {
        let removed = self.redo.len();
        self.redo.clear();
        removed
    }

    /// Number of commands currently undoable. A [`CompoundCommand`]
    /// counts as one, however many children it groups.
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    /// Number of commands currently redoable. A [`CompoundCommand`]
    /// counts as one, however many children it groups.
    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    /// Total number of entries retained across both stacks
    /// (`undo_len + redo_len`): the combined history length a
    /// history panel would show before any clearing. Pure: only
    /// reads the existing [`undo_len`](Self::undo_len) /
    /// [`redo_len`](Self::redo_len) accessors.
    pub fn history_total_len(&self) -> usize {
        self.undo_len() + self.redo_len()
    }

    /// One-line undo/redo state, e.g. `"Undo: 2 · Redo: 1"`, for a
    /// status or Edit-menu display. Pure: only reads
    /// [`undo_len`](Self::undo_len) and [`redo_len`](Self::redo_len).
    pub fn undo_redo_state_label(&self) -> String {
        format!("Undo: {} · Redo: {}", self.undo_len(), self.redo_len())
    }

    /// Maximum undo entries retained (`0` = unbounded; see
    /// [`with_capacity`](Self::with_capacity) and
    /// [`DEFAULT_MAX_HISTORY`]).
    pub fn max_history(&self) -> usize {
        self.max_history
    }

    /// Change the maximum number of undo entries retained.
    ///
    /// Semantics:
    ///
    /// - `max_history == 0` means unbounded (never evict).
    /// - If the undo stack is now over the cap, the OLDEST entries are
    ///   evicted immediately (front of the stack first), as in
    ///   [`execute`](Self::execute)'s trimming. Already-applied state is
    ///   not reverted; evicted entries simply can no longer be undone.
    ///   Entries evicted earlier are never resurrected by growing the cap.
    /// - Changing the cap to a *different* value clears the redo stack:
    ///   redo entries were undone under the old cap and may logically
    ///   follow undo entries the change evicted, so the redo branch may
    ///   no longer be consistent — dropping it is the conservative
    ///   choice. Setting the cap to its current value is not a change:
    ///   the redo stack is preserved (and trimming is a no-op, since the
    ///   existing paths already maintain the invariant).
    /// - Growing the cap never evicts undo entries; setting the cap to 0
    ///   evicts nothing (0 is unbounded, not a literal cap of zero).
    pub fn set_max_history(&mut self, max_history: usize) {
        if max_history != self.max_history {
            self.redo.clear();
        }
        self.max_history = max_history;
        self.trim_undo();
    }

    /// Backwards-compatible alias for [`max_history`](Self::max_history):
    /// maximum undo entries retained (see [`DEFAULT_MAX_HISTORY`]).
    /// Note the accompanying change of meaning for 0 documented on
    /// [`with_capacity`](Self::with_capacity): 0 now means unbounded.
    pub fn capacity(&self) -> usize {
        self.max_history()
    }

    /// Backwards-compatible alias for
    /// [`set_max_history`](Self::set_max_history), with identical
    /// semantics (including redo clearing on change and 0 = unbounded).
    pub fn set_capacity(&mut self, max_history: usize) {
        self.set_max_history(max_history);
    }

    /// Label of the command [`undo`](Self::undo) would revert next.
    pub fn peek_undo_label(&self) -> Option<&str> {
        self.undo.last().map(|cmd| cmd.label())
    }

    /// Label of the command [`redo`](Self::redo) would re-apply next.
    pub fn peek_redo_label(&self) -> Option<&str> {
        self.redo.last().map(|cmd| cmd.label())
    }

    /// Combined undo+redo history as panel rows, in chronological
    /// order (T1657; simplified from the web `HistoryPanel.tsx`, which
    /// merges its action history with a separate clip stack, sorts by
    /// timestamp, and only highlights the current row — see
    /// [`HistoryEntry`] for the exact ordering/cursor semantics).
    ///
    /// The list is the undo stack oldest-to-newest followed by the
    /// redo stack in re-apply order — i.e. the redo vec reversed,
    /// because its last element is the next command `redo` would pop
    /// while the earliest future state is its first element. The
    /// cursor between the applied past and the redoable future is at
    /// position `undo_len`: entries before it are applied, the entry
    /// at `undo_len - 1` (if any) `is_current`, and the rest are
    /// redoable. A [`CompoundCommand`] is one entry, labelled with the
    /// group's label. Pure: the stacks are only read.
    pub fn history_entries(&self) -> Vec<HistoryEntry> {
        let undo_len = self.undo.len();
        let mut entries = Vec::with_capacity(undo_len + self.redo.len());
        for (index, cmd) in self.undo.iter().enumerate() {
            entries.push(HistoryEntry {
                label: cmd.label().to_owned(),
                is_current: index + 1 == undo_len,
                index,
            });
        }
        for (offset, cmd) in self.redo.iter().rev().enumerate() {
            entries.push(HistoryEntry {
                label: cmd.label().to_owned(),
                is_current: false,
                index: undo_len + offset,
            });
        }
        entries
    }

    /// Labels of [`history_entries`](Self::history_entries) in the
    /// same combined order (applied oldest-to-newest, then redoable
    /// in re-apply order), without the current-position marker — use
    /// `history_entries` when the marker (or an entry's `index`, for
    /// [`jump_to_history_index`](Self::jump_to_history_index)) is
    /// needed.
    pub fn history_labels(&self) -> Vec<String> {
        self.history_entries()
            .into_iter()
            .map(|entry| entry.label)
            .collect()
    }

    /// Label of the current history entry — the last applied entry,
    /// i.e. the [`HistoryEntry`] with `is_current` set in
    /// [`history_entries`](Self::history_entries) — returned as an owned
    /// `String` (cf. [`peek_undo_label`](Self::peek_undo_label), which
    /// borrows the same top-of-undo-stack command's label directly).
    ///
    /// `None` when the undo stack is empty: on an empty history, and
    /// also after undoing everything, when the cursor sits before the
    /// first entry and no entry is current (see [`HistoryEntry`]).
    /// Pure: the stacks are only read, via `history_entries`.
    pub fn current_history_label(&self) -> Option<String> {
        self.history_entries()
            .into_iter()
            .find(|entry| entry.is_current)
            .map(|entry| entry.label)
    }

    /// Labels of the redo branch: the entries after the current one in
    /// [`history_entries`](Self::history_entries), in the combined
    /// list's documented order — i.e. the order `redo` would re-apply
    /// them (oldest future first, *not* the redo vec's own
    /// most-recently-undone-last order).
    ///
    /// When no entry is current (undo stack empty: an empty history,
    /// or everything undone), every entry is redoable, so all of
    /// [`history_labels`](Self::history_labels) is the branch. Empty
    /// when nothing is redoable (all entries applied, or no history).
    /// A new [`execute`](Self::execute) clears the redo stack, so the
    /// branch is empty again after a diverging edit. Pure: the stacks
    /// are only read, via `history_entries`.
    pub fn redo_branch_labels(&self) -> Vec<String> {
        let entries = self.history_entries();
        let branch_start = entries
            .iter()
            .position(|entry| entry.is_current)
            .map(|index| index + 1)
            .unwrap_or(0);
        entries[branch_start..]
            .iter()
            .map(|entry| entry.label.clone())
            .collect()
    }

    /// Jump to the state immediately after the history entry at
    /// combined position `index` (see [`HistoryEntry`]), by undoing
    /// or redoing repeatedly: equivalent to
    /// [`jump_to`](Self::jump_to) `(index + 1)`. Jumping to the
    /// current entry (`index + 1 == undo_len`) is a no-op returning
    /// `true`.
    ///
    /// Note there is no clips-vector argument: unlike the sketch this
    /// API descends from, this stack's `undo`/`redo` take none —
    /// commands apply themselves through the shared handle they own
    /// (see the module docs), so repeated `undo()`/`redo()` calls are
    /// the whole mechanism.
    ///
    /// Returns `false`, leaving both stacks (and the applied state)
    /// completely untouched, when `index` is out of range
    /// (`index >= undo_len + redo_len`, including any index on an
    /// empty history). The loops are bounded by the precomputed step
    /// count, so this cannot spin even if the stacks were somehow
    /// inconsistent (`undo`/`redo` returning `false` mid-jump also
    /// stops with `false`, with the steps already taken kept).
    pub fn jump_to_history_index(&mut self, index: usize) -> bool {
        let total_len = self.undo.len() + self.redo.len();
        if index >= total_len {
            return false;
        }
        self.jump_to(index + 1)
    }

    /// Move the history cursor to `target_undo_len` applied entries —
    /// the cursor-position counterpart of
    /// [`jump_to_history_index`](Self::jump_to_history_index) (which
    /// targets `index + 1`): `0` undoes everything (the state before
    /// the first entry, which has no [`HistoryEntry`]), `undo_len +
    /// redo_len` re-applies everything, and `target_undo_len ==
    /// undo_len` (the current position) is a no-op returning `true`.
    /// Implemented as repeated [`undo`](Self::undo) /
    /// [`redo`](Self::redo) calls (no clips argument — commands own
    /// their shared target, see [`jump_to_history_index`](Self::jump_to_history_index));
    /// a new edit is *not* recorded, so this never clears the redo
    /// branch the way [`execute`](Self::execute) does.
    ///
    /// Returns `false`, untouched, when `target_undo_len` exceeds the
    /// combined `undo_len + redo_len`. Loops are bounded by the
    /// precomputed distance to the target.
    pub fn jump_to(&mut self, target_undo_len: usize) -> bool {
        let total_len = self.undo.len() + self.redo.len();
        if target_undo_len > total_len {
            return false;
        }
        if target_undo_len < self.undo.len() {
            let steps = self.undo.len() - target_undo_len;
            for _ in 0..steps {
                if !self.undo() {
                    return false;
                }
            }
        } else if target_undo_len > self.undo.len() {
            let steps = target_undo_len - self.undo.len();
            for _ in 0..steps {
                if !self.redo() {
                    return false;
                }
            }
        }
        true
    }

    /// Take a named version of `clips` at `now_unix` (Unix seconds):
    /// clone the whole list into a [`HistoryVersion`] carrying `name`
    /// and the timestamp verbatim, and return it for the caller to
    /// store app-side (the stack keeps no versions — see
    /// [`HistoryVersion`]).
    ///
    /// Pure: neither stack nor `clips` is mutated, and no history entry
    /// is recorded, so taking a version never disturbs undo/redo (a
    /// pending redo branch survives a take). The clips are cloned
    /// (`to_vec`), so later mutation of the source slice cannot leak
    /// into the version. An empty clip list is a valid version. This
    /// is a method on the stack for namespacing (the stack itself
    /// currently needs nothing from `self`); storage is the caller's:
    ///
    /// ```text
    /// // App-side follow-up sketch (e.g. `versions: Vec<HistoryVersion<_>>`
    /// // next to this stack in editor state):
    /// let version = stack.take_version("Rough cut", &clips, now_unix)?;
    /// versions.push(version);
    /// ```
    ///
    /// # Errors
    ///
    /// `name` trimmed of surrounding whitespace must be non-empty; the
    /// stored name is the trimmed form. An empty or whitespace-only
    /// name returns `Err("version name must not be empty")` (the
    /// `Result<_, String>` convention of [`Undoable::redo_checked`])
    /// rather than silently inventing a fallback name — callers that
    /// want an automatic name can supply one themselves (e.g.
    /// `format!("Version {}", n)`). A failed take mutates nothing.
    pub fn take_version<C: Clone>(
        &self,
        name: &str,
        clips: &[C],
        now_unix: i64,
    ) -> Result<HistoryVersion<C>, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("version name must not be empty".to_string());
        }
        Ok(HistoryVersion {
            name: name.to_owned(),
            created_unix_secs: now_unix,
            clips: clips.to_vec(),
        })
    }

    /// Restore `version` into the shared clip list `clips`, recording
    /// the restore on the undo stack so it can itself be undone.
    ///
    /// The restore is executed as a [`SnapshotCommand`] through
    /// [`execute`](Self::execute), with `before` = a clone of the
    /// current shared contents and `after` = `version.clips`:
    /// executing applies `after` immediately (wholesale replacement
    /// via [`replace_all`], including length changes), pushes one undo
    /// entry labelled `Restore version {name}`, clears the redo stack,
    /// and applies the history cap — exactly like any other executed
    /// command. [`undo`](Self::undo) therefore returns to the exact
    /// pre-restore list and [`redo`](Self::redo) re-applies the
    /// version. `version` itself is never mutated. Restoring a version
    /// equal to the current list still records the (no-op) entry,
    /// matching [`SnapshotCommand`] semantics for an unchanged
    /// snapshot.
    ///
    /// Always returns `true`: wholesale replacement cannot fail, so
    /// there is no failure case to report (the `bool` mirrors
    /// `undo`/`redo` and leaves room for future fallibility without a
    /// signature change).
    ///
    /// # Why `clips` is a [`SharedClips`] (not `&mut Vec<C>`)
    ///
    /// Commands on this stack take no state argument (see the module
    /// docs): a stored [`SnapshotCommand`] mutates the shared handle
    /// it owns, and later `undo`/`redo` calls receive no clip list —
    /// they can only reach that shared handle. A `&mut Vec<C>`
    /// parameter could apply the restore once, but the recorded
    /// command would act on a detached mirror and undo would never
    /// reach the caller's vector. So, like every other command
    /// constructor in this module, restore targets a `SharedClips<C>`.
    /// Callers whose live list is a plain `Vec` follow the existing
    /// mirror pattern: restore into the undo mirror, then copy the
    /// mirror back — the same copy the app already makes after
    /// undo/redo. Versions are stored and listed app-side (the stack
    /// holds none), e.g.:
    ///
    /// ```text
    /// // App-side follow-up (storage lives in app state, not this wave):
    /// //   versions: Vec<HistoryVersion<TimelineClip>>
    /// // Take + store:
    /// //   versions.push(stack.take_version("Rough cut", &mirror.borrow(), now_unix)?);
    /// // List (the stack holds no versions for a `list_versions` to read):
    /// //   versions.iter().map(|v| (v.name.as_str(), v.created_unix_secs))
    /// // Restore into the mirror, then mirror -> live list:
    /// //   stack.restore_version(&versions[i], &mirror);
    /// //   timeline_clips = mirror.borrow().clone();
    /// ```
    pub fn restore_version<C: Clone + 'static>(
        &mut self,
        version: &HistoryVersion<C>,
        clips: &SharedClips<C>,
    ) -> bool {
        let before = clips.borrow().clone();
        let cmd = SnapshotCommand::with_replace(
            clips.clone(),
            format!("Restore version {}", version.name),
            &before,
            &version.clips,
        );
        self.execute(Box::new(cmd));
        true
    }

    /// Positional index of the clip [`undo`](Self::undo) would revert
    /// next, when that command is a single-clip move addressable by
    /// position (see [`Undoable::moved_clip_index`]). Read this
    /// *before* calling `undo()` pops the command. `None` when the
    /// undo stack is empty or the top command is not such a move —
    /// callers must fall back to a wholesale restore.
    pub fn peek_undo_moved_clip_index(&self) -> Option<usize> {
        self.undo.last().and_then(|cmd| cmd.moved_clip_index())
    }

    /// Positional index of the clip [`redo`](Self::redo) would
    /// re-apply next, when that command is a single-clip move
    /// addressable by position (see [`Undoable::moved_clip_index`]).
    /// Read this *before* calling `redo()` pops the command. `None`
    /// when the redo stack is empty or the top command is not such a
    /// move — callers must fall back to a wholesale restore.
    pub fn peek_redo_moved_clip_index(&self) -> Option<usize> {
        self.redo.last().and_then(|cmd| cmd.moved_clip_index())
    }

    /// Evict the oldest undo entries (front of the vec) beyond
    /// `max_history`. No-op when `max_history == 0` (unbounded).
    ///
    /// The container stays a `Vec`, so each `remove(0)` shifts the tail
    /// in O(n). That is accepted deliberately: when capped, n is bounded
    /// by the cap (200 by default), eviction happens at most once per
    /// `execute`/`redo` in steady state, and when unbounded nothing is
    /// evicted at all — so the cost is trivial either way and switching
    /// to a `VecDeque` would be churn without API benefit.
    fn trim_undo(&mut self) {
        while self.max_history > 0 && self.undo.len() > self.max_history {
            self.undo.remove(0);
        }
    }
}

impl Default for CommandStack {
    fn default() -> Self {
        Self::new()
    }
}

/// One-line undo/redo state, e.g. `"Undo: 2 · Redo: 1"`, for a status
/// or Edit-menu display. Equivalent to
/// [`CommandStack::undo_redo_state_label`] (the free-function
/// counterpart, mirroring [`snapshot_command`]). Pure: only reads
/// `stack` via that method; the stack is not mutated.
pub fn undo_redo_state_label(stack: &CommandStack) -> String {
    stack.undo_redo_state_label()
}

/// Whether `stack`'s combined history contains an entry labelled
/// `label`. Searches [`CommandStack::history_labels`] (applied entries
/// oldest-to-newest, then the redoable entries in re-apply order), so
/// undone-but-redoable entries count too. The query is trimmed of
/// surrounding whitespace and compared exactly (case-sensitively)
/// against each stored label verbatim. A blank (empty or
/// whitespace-only) query always returns `false`, even if a stored
/// label would be blank. Pure: the stack is only read.
pub fn stack_contains_label(stack: &CommandStack, label: &str) -> bool {
    let label = label.trim();
    if label.is_empty() {
        return false;
    }
    stack
        .history_labels()
        .iter()
        .any(|entry| entry.as_str() == label)
}

/// Number of entries in `stack`'s combined history labelled `label`
/// (see [`stack_contains_label`] for the search and matching rules);
/// `0` when no entry matches, including for a blank (empty or
/// whitespace-only) query. Duplicate labels each count. Pure: the
/// stack is only read.
pub fn stack_label_count(stack: &CommandStack, label: &str) -> usize {
    let label = label.trim();
    if label.is_empty() {
        return 0;
    }
    stack
        .history_labels()
        .iter()
        .filter(|entry| entry.as_str() == label)
        .count()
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
///
/// The `track` argument is deliberately ignored (`_track`): the demo
/// [`Clip`] type has no track field, so this stand-in apply fn cannot
/// record it (smaller diff than adding a field to `Clip` and updating
/// every literal). Real apply fns (e.g. `apply_timeline_move` in
/// `app.rs`) assign `track` to the clip's track absolutely.
pub fn apply_clip_move(clips: &mut Vec<Clip>, clip_id: &str, start: f64, _track: usize) {
    if let Some(clip) = clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.start = start;
    }
}

/// Moves one clip from `(from_start_sec, from_track)` to
/// `(to_start, to_track)` (start in seconds, track a track index) in a
/// shared clip vector. Owns before/after values plus a clone of the
/// shared handle and an apply fn pointer — no borrowed state, no
/// closures.
///
/// `undo` sets the clip back to `(from_start_sec, from_track)`; `redo`
/// sets it to `(to_start, to_track)`. Because both are absolute
/// assignments (and a missing clip is a no-op), undo/redo stay safe if
/// the clip was edited or deleted in between.
///
/// `from_start_sec` is the seconds-suffixed name matching
/// `TimelineClip::start_sec` (T1251); `from_start` is retained as its
/// backwards-compatible alias. Every constructor in this module sets
/// the two equal, and [`with_from_start_sec`](Self::with_from_start_sec)
/// updates both together; new code should read/write
/// `from_start_sec` (directly writing only one of the two pub fields
/// leaves the other stale, and `undo` applies `from_start_sec`).
pub struct MoveClipCommand<C> {
    pub clip_id: String,
    /// Start (seconds) before the move; applied by `undo` via its
    /// `from_start_sec` twin. Kept equal to `from_start_sec` by every
    /// constructor and by `with_from_start_sec`.
    pub from_start: f64,
    pub to_start: f64,
    /// Start (seconds) before the move; applied by `undo`. This is the
    /// canonical field `undo` reads (see the type docs on the
    /// `from_start` alias).
    pub from_start_sec: f64,
    /// Track index before the move; applied by `undo`.
    pub from_track: usize,
    /// Track index after the move; applied by `redo`.
    pub to_track: usize,
    clips: SharedClips<C>,
    apply: ApplyMoveFn<C>,
    label: String,
}

impl<C> MoveClipCommand<C> {
    /// Command over `clips` using a custom `apply` fn for clip type `C`
    /// (for any future real timeline clip type, or other clip-like items).
    ///
    /// The apply fn receives the locked vector plus
    /// `(clip_id, start_sec, track)`; it must not access the
    /// same [`SharedClips`] handle re-entrantly (that would panic on the
    /// `RefCell` borrow).
    pub fn with_apply(
        clips: SharedClips<C>,
        clip_id: impl Into<String>,
        from_start: f64,
        to_start: f64,
        from_track: usize,
        to_track: usize,
        apply: ApplyMoveFn<C>,
    ) -> Self {
        let clip_id = clip_id.into();
        let label = format!("Move clip {clip_id}");
        Self {
            clip_id,
            from_start,
            to_start,
            from_start_sec: from_start,
            from_track,
            to_track,
            clips,
            apply,
            label,
        }
    }

    /// Move the clip at positional `clip_index` in `clips` from
    /// `from_start_sec` to `to_start` (seconds), using `apply`. The
    /// index is recorded as the decimal string `clip_id`, exactly as
    /// the timeline app records it (`apply_timeline_move` in `app.rs`
    /// parses it back), so [`moved_clip_index`](Self::moved_clip_index)
    /// recovers it without any extra stored field. Argument order is
    /// `(clips, from_start_sec, to_start, from_track, to_track,
    /// clip_index, apply)` (T1251's
    /// `new_with_from(old_start, new_start, index)` sketch, with the
    /// shared handle first to match `with_apply`).
    pub fn new_with_from(
        clips: SharedClips<C>,
        from_start_sec: f64,
        to_start: f64,
        from_track: usize,
        to_track: usize,
        clip_index: usize,
        apply: ApplyMoveFn<C>,
    ) -> Self {
        Self::with_apply(
            clips,
            clip_index.to_string(),
            from_start_sec,
            to_start,
            from_track,
            to_track,
            apply,
        )
    }

    /// Set the pre-move start (seconds), updating both
    /// [`from_start_sec`](Self::from_start_sec) and its `from_start`
    /// alias together, then return the command for chaining on a
    /// freshly constructed value.
    pub fn with_from_start_sec(mut self, from_start_sec: f64) -> Self {
        self.from_start_sec = from_start_sec;
        self.from_start = from_start_sec;
        self
    }

    /// Positional index encoded in `clip_id`, if it is
    /// one: the timeline app records a move of clip `n` with
    /// `clip_id == n.to_string()` (see [`new_with_from`](Self::new_with_from)
    /// and `apply_timeline_move` in `app.rs`), so this agrees with that
    /// apply fn exactly — a real id like `"c1"`, `"-1"`, a leading-space
    /// id, or an overflowing decimal all parse to `None`.
    pub fn clip_index(&self) -> Option<usize> {
        self.clip_id.parse::<usize>().ok()
    }

    /// Alias for [`clip_index`](Self::clip_index): the positional index
    /// this command moves, when `clip_id` encodes one (the form the
    /// [`Undoable::moved_clip_index`] trait query and the
    /// `CommandStack` peeks use).
    pub fn moved_clip_index(&self) -> Option<usize> {
        self.clip_index()
    }

    /// The shared clip vector this command mutates.
    pub fn clips(&self) -> &SharedClips<C> {
        &self.clips
    }

    fn set_start_and_track(&self, start: f64, track: usize) {
        (self.apply)(&mut self.clips.borrow_mut(), &self.clip_id, start, track);
    }
}

impl<C> Undoable for MoveClipCommand<C> {
    fn undo(&mut self) {
        self.set_start_and_track(self.from_start_sec, self.from_track);
    }

    fn redo(&mut self) {
        self.set_start_and_track(self.to_start, self.to_track);
    }

    fn moved_clip_index(&self) -> Option<usize> {
        self.clip_index()
    }

    fn label(&self) -> &str {
        &self.label
    }
}

impl MoveClipCommand<Clip> {
    /// Move clip `clip_id` in `clips` from `(from_start, from_track)` to
    /// `(to_start, to_track)`, using [`apply_clip_move`]. `from_start`
    /// is recorded into both `from_start` and `from_start_sec` (see the
    /// type docs); `from_track`/`to_track` are recorded and applied by
    /// `undo`/`redo`, though the demo apply fn ignores the track (see
    /// [`apply_clip_move`]).
    pub fn new(
        clips: SharedClips<Clip>,
        clip_id: impl Into<String>,
        from_start: f64,
        to_start: f64,
        from_track: usize,
        to_track: usize,
    ) -> Self {
        Self::with_apply(
            clips,
            clip_id,
            from_start,
            to_start,
            from_track,
            to_track,
            apply_clip_move,
        )
    }

    // NOTE: no `Clip`-specialized `new_with_from` — it would duplicate
    // the generic inherent method for `MoveClipCommand<Clip>`. Demo
    // callers use the generic form with `apply_clip_move`, or `new`.
}

/// Convenience alias for the common demo-clip instantiation.
pub type ClipMoveCommand = MoveClipCommand<Clip>;

/// Clone the single clip at `index` from the live timeline list into
/// the undo mirror list: `undo_clips[index] = timeline_clips[index]`
/// (one clip deep-cloned, every other index untouched). This is the
/// targeted replacement for a whole-vector mirror sync on panel-edit
/// paths that touch one clip (e.g. a keyframes edit on the selected
/// clip): the app calls it when the edit changed, instead of
/// re-cloning the entire timeline into the mirror (T1251 /
/// UNDO-CLONE-COST-AUDIT recommendations; PERF-FIX-PLAN Phase 4a/4d).
///
/// Generic over the clip type `T: Clone` (matching this module's
/// no-concrete-clip-type design), so the timeline app's
/// `&mut Vec<timeline::TimelineClip>` / `&[timeline::TimelineClip]`
/// call sites need no conversion: the element type is inferred.
///
/// Returns `true` when the clone happened. Returns `false` — leaving
/// both vectors completely untouched, never panicking — when `index`
/// is out of range in *either* vector (including a shorter mirror:
/// the caller owns the wholesale-sync fallback that re-establishes
/// index alignment, exactly as the keyframes-window inline sync in
/// `app.rs` did before this helper existed). The two lists must be
/// index-aligned for the sync to be meaningful; this helper checks
/// bounds only, not alignment of lengths beyond `index`, so a caller
/// that knows the lists have diverged structurally should wholesale
/// sync instead. No contiguous-range variant is provided: every
/// current panel/move edit addresses one index, and structural edits
/// change lengths/alignment (insert/remove), which a range sync
/// cannot express — a range helper would be dead API (T1251 item 3,
/// skipped deliberately).
pub fn sync_clip_from_timeline<T: Clone>(
    undo_clips: &mut Vec<T>,
    timeline_clips: &[T],
    index: usize,
) -> bool {
    if index >= undo_clips.len() || index >= timeline_clips.len() {
        return false;
    }
    undo_clips[index] = timeline_clips[index].clone();
    true
}

/// Trims one clip: `redo` applies `after` and `undo` applies `before`,
/// each a `(start, duration)` pair in seconds, to the clip at
/// `clip_index` in the shared vector, via the supplied
/// [`ApplyTrimFn`]. Mirrors [`MoveClipCommand`] (shared handle +
/// fn-pointer apply + absolute before/after values, no borrowed state,
/// no closures) at single-clip granularity, and is the targeted
/// counterpart for a trim of [`SnapshotCommand`]: undoing this command
/// touches only the one clip, preserving intervening edits to other
/// clips, instead of overwriting the whole list with a snapshot.
///
/// The command is generic over the clip type `T` with no trait bound
/// (deliberately no `TrimTarget`-style trait): `undo.rs` knows nothing
/// about any concrete clip type's fields. The caller supplies the
/// specialized apply fn — in `app.rs`, an `apply_timeline_trim` for
/// `Vec<timeline::TimelineClip>` mirroring `apply_timeline_move`
/// there: set `start_sec`/`duration_sec` on `clips.get_mut(clip_index)`
/// (sanitised), and do nothing when that is `None`. A trim changes
/// neither the vector's length nor its order, so index-aligned
/// parallel metadata (e.g. `app.rs`'s `clip_media` vec) needs no
/// adjustment from the apply fn.
///
/// # Index-staleness caveat (contract)
///
/// The command stores a *position* (`clip_index`), not a clip
/// identity. That is the same index basis the app already uses for
/// moves: `apply_timeline_move` receives the index stringified into
/// `MoveClipCommand`'s `clip_id` and parses it back, whereas here the
/// index travels as a native `usize` and the apply fn receives it
/// directly — no string round-trip, but equally no identity check.
/// (In this module, the demo [`Clip`] move command's `clip_id` *is* a
/// real identity; the app's timeline use of it is not.)
///
/// Consequently, if clips are inserted, removed, or reordered before
/// `clip_index` between `execute` and a later undo/redo, the index
/// may address a different clip — which no apply fn can detect,
/// because `T` is assumed to expose no identity to check — or fall
/// out of range. The apply-fn contract (see [`ApplyTrimFn`]) is that
/// an out-of-range index is a silent no-op, never a panic. Callers
/// must only record a trim whose index stays stable under normal
/// stack LIFO discipline, and must invalidate/resync the stack on
/// structural edits that shift indices (the app's delete path already
/// does this: it clears the undo stack and re-syncs the shared clips
/// after removing a clip).
///
/// Values are stored and applied verbatim as absolute assignments:
/// no validation or clamping happens in the command itself, so
/// undo/redo stay idempotent and align with whichever sanitisation
/// the apply fn performs. Like `MoveClipCommand::with_apply`, the
/// apply fn receives the locked vector and must not access the same
/// [`SharedClips`] handle re-entrantly (that would panic on the
/// `RefCell` borrow). Callers normally do not pre-apply the trim:
/// [`CommandStack::execute`] calls `redo` once, applying `after`.
/// (For a live trim drag already applied to the list, that first
/// `redo` simply re-applies `after` absolutely — idempotent, exactly
/// as for moves.)
pub struct TrimClipCommand<T> {
    /// Index of the trimmed clip in the shared vector (see the
    /// index-staleness caveat in the type docs).
    pub clip_index: usize,
    /// `(start, duration)` in seconds before the trim; applied by `undo`.
    pub before: (f32, f32),
    /// `(start, duration)` in seconds after the trim; applied by `redo`.
    pub after: (f32, f32),
    clips: SharedClips<T>,
    apply: ApplyTrimFn<T>,
    label: String,
}

impl<T> TrimClipCommand<T> {
    /// Trim the clip at `clip_index` in `clips` from `before` to
    /// `after`, each a `(start, duration)` pair in seconds, using the
    /// caller-supplied `apply` fn (required: there is no default
    /// apply fn and no trait bound on `T` — see the type docs).
    /// Equivalent to [`with_apply`](Self::with_apply) with the pairs
    /// unpacked.
    pub fn new(
        clips: SharedClips<T>,
        clip_index: usize,
        before: (f32, f32),
        after: (f32, f32),
        apply: ApplyTrimFn<T>,
    ) -> Self {
        Self::with_apply(clips, clip_index, before.0, before.1, after.0, after.1, apply)
    }

    /// Trim command over `clips` using a custom `apply` fn for clip
    /// type `T` (mirrors `MoveClipCommand::with_apply`): the apply fn
    /// receives the locked vector and must not access the same
    /// [`SharedClips`] handle re-entrantly (that would panic on the
    /// `RefCell` borrow). `before_start`/`before_duration` are
    /// restored on undo; `after_start`/`after_duration` are applied
    /// on redo.
    pub fn with_apply(
        clips: SharedClips<T>,
        clip_index: usize,
        before_start: f32,
        before_duration: f32,
        after_start: f32,
        after_duration: f32,
        apply: ApplyTrimFn<T>,
    ) -> Self {
        Self {
            clip_index,
            before: (before_start, before_duration),
            after: (after_start, after_duration),
            clips,
            apply,
            label: "Trim clip".to_string(),
        }
    }

    /// The shared clip vector this command mutates.
    pub fn clips(&self) -> &SharedClips<T> {
        &self.clips
    }

    fn set_trim(&self, start: f32, duration: f32) {
        (self.apply)(
            &mut self.clips.borrow_mut(),
            self.clip_index,
            start,
            duration,
        );
    }
}

impl<T> Undoable for TrimClipCommand<T> {
    fn undo(&mut self) {
        self.set_trim(self.before.0, self.before.1);
    }

    fn redo(&mut self) {
        self.set_trim(self.after.0, self.after.1);
    }

    fn label(&self) -> &str {
        &self.label
    }
}

/// Default [`ApplySnapshotFn`]: replace `target`'s contents wholesale
/// with a clone of `snapshot` (clear, then extend). The length may
/// change in either direction, including to or from empty. Idempotent:
/// applying the same snapshot twice yields the same vector.
pub fn replace_all<T: Clone>(target: &mut Vec<T>, snapshot: &[T]) {
    target.clear();
    target.extend(snapshot.iter().cloned());
}

/// Whole-vector snapshot command: `redo` applies the `after`
/// snapshot and `undo` applies the `before` snapshot to the shared
/// target vector, via the supplied [`ApplySnapshotFn`]. Mirrors
/// [`MoveClipCommand`] (shared handle + fn-pointer apply + absolute
/// before/after values, no borrowed state, no closures), but at
/// whole-list granularity instead of one clip's `start`.
///
/// # When to use this vs [`MoveClipCommand`]
///
/// - Use a snapshot for whole-list operations whose natural recorded
///   form is the complete list before and after: e.g. the
///   trim-release snapshot (a trim drag live-applies, unrecorded,
///   while dragging; on release, record `before` = the list as the
///   drag started and `after` = the list as it ended, so the finished
///   trim becomes undoable), or bulk edits such as clearing,
///   reordering, filtering, or replacing the whole list.
/// - Prefer [`MoveClipCommand`] for fine-grained single-clip moves:
///   it touches only one clip's `start`, so undoing it preserves any
///   other changes to the list. A snapshot undo/redo overwrites the
///   entire vector, so it discards intervening changes to the list
///   that are not part of the recorded history (under normal stack
///   LIFO discipline recorded intervening commands are undone first,
///   but unrecorded live edits would be clobbered). It also costs
///   O(n) clones of `T` per snapshot.
/// - Use [`SnapshotCommand::new`] with a custom apply fn when the
///   live vector is not a plain copy of the snapshot (e.g. the
///   snapshot must be projected, reindexed, or otherwise translated
///   into the live list); use [`SnapshotCommand::with_replace`] /
///   [`snapshot_command`] when the live list is exactly the snapshot.
///
/// Both snapshots are cloned at construction, so later mutation of
/// the caller's source slices does not affect the command. Applying
/// a snapshot is an absolute assignment (with the default
/// [`replace_all`] apply fn), so `undo`/`redo` stay correct even if
/// the target was touched in between — the snapshot simply wins.
/// Like `MoveClipCommand::with_apply`, the apply fn receives the
/// locked vector and must not access the same shared handle
/// re-entrantly (that would panic on the `RefCell` borrow).
pub struct SnapshotCommand<T> where T: Clone {
    /// Label shown for this command (see [`Undoable::label`]).
    pub label: String,
    /// Whole list before the operation (cloned at construction);
    /// applied by `undo`.
    pub before: Vec<T>,
    /// Whole list after the operation (cloned at construction);
    /// applied by `redo`.
    pub after: Vec<T>,
    target: SharedClips<T>,
    apply: ApplySnapshotFn<T>,
}

impl<T: Clone> SnapshotCommand<T> {
    /// Snapshot command over `target` using a custom `apply` fn
    /// (mirrors `MoveClipCommand::with_apply`): `apply` receives the
    /// locked target vector and the snapshot slice (`after` on redo,
    /// `before` on undo) and must make the target reflect that
    /// snapshot. It must not access the same [`SharedClips`] handle
    /// re-entrantly (that would panic on the `RefCell` borrow).
    ///
    /// `before` and `after` are cloned (`to_vec`), so the command
    /// owns its snapshots outright.
    pub fn new(
        target: SharedClips<T>,
        label: impl Into<String>,
        before: &[T],
        after: &[T],
        apply: ApplySnapshotFn<T>,
    ) -> Self {
        Self {
            label: label.into(),
            before: before.to_vec(),
            after: after.to_vec(),
            target,
            apply,
        }
    }

    /// Snapshot command over `target` using the default
    /// [`replace_all`] apply fn: the live vector is replaced
    /// wholesale with a clone of the snapshot.
    pub fn with_replace(
        target: SharedClips<T>,
        label: impl Into<String>,
        before: &[T],
        after: &[T],
    ) -> Self {
        Self::new(target, label, before, after, replace_all)
    }

    /// The shared target vector this command mutates.
    pub fn target(&self) -> &SharedClips<T> {
        &self.target
    }

    fn apply_snapshot(&self, snapshot: &[T]) {
        (self.apply)(&mut self.target.borrow_mut(), snapshot);
    }
}

impl<T: Clone> Undoable for SnapshotCommand<T> {
    fn undo(&mut self) {
        self.apply_snapshot(&self.before);
    }

    fn redo(&mut self) {
        self.apply_snapshot(&self.after);
    }

    fn label(&self) -> &str {
        &self.label
    }
}

/// Whole-vector snapshot command over `target` using [`replace_all`].
/// Equivalent to [`SnapshotCommand::with_replace`] (the free-function
/// counterpart, mirroring [`compound`]).
pub fn snapshot_command<T: Clone>(
    target: SharedClips<T>,
    label: impl Into<String>,
    before: &[T],
    after: &[T],
) -> SnapshotCommand<T> {
    SnapshotCommand::with_replace(target, label, before, after)
}

/// Normalise a clip-marker list to the absent-on-clear form: an
/// empty list becomes `None` (see [`ClipMarkersSnapshotCommand`]).
fn normalize_clip_markers(markers: Option<Vec<model::Marker>>) -> Option<Vec<model::Marker>> {
    markers.filter(|markers| !markers.is_empty())
}

/// The clip at flattened typed-timeline `clip_index` (track order,
/// then clip order within the track), or `None` when out of range.
fn typed_clip_at_mut<'a>(
    project: &'a mut model::ProjectFile,
    clip_index: usize,
) -> Option<&'a mut model::Clip> {
    project
        .project
        .timeline
        .tracks
        .iter_mut()
        .flat_map(|track| track.clips.iter_mut())
        .nth(clip_index)
}

/// Normalise a media-marker list to the absent-on-clear form: an
/// empty list becomes `None` (see [`MediaMarkersSnapshotCommand`]).
fn normalize_media_markers(markers: Option<Vec<model::Marker>>) -> Option<Vec<model::Marker>> {
    markers.filter(|markers| !markers.is_empty())
}

/// The media-library item with `media_id`, or `None` when no item
/// carries that id (see [`MediaMarkersSnapshotCommand`]).
fn media_item_by_id_mut<'a>(
    project: &'a mut model::ProjectFile,
    media_id: &str,
) -> Option<&'a mut model::MediaItem> {
    project
        .project
        .media_library
        .items
        .iter_mut()
        .find(|item| item.id == media_id)
}

/// Whole-list clip-marker snapshot for one typed timeline clip
/// (T3081; T3054 §S2/D3): `redo` writes [`after`](Self::after) onto
/// the addressed clip's `markers`, `undo` writes
/// [`before`](Self::before), each as an absolute assignment
/// mirroring the web `clipmarker/set` action (one undo step per
/// add/edit/remove, always carrying the whole replacement list).
/// This is the typed-model counterpart of [`SnapshotCommand`] at
/// single-clip granularity — and of the app-side
/// `SubtitleSnapshotCommand` in `app.rs` (a whole-list snapshot over
/// a shared handle, copied back onto the typed model at the undo
/// jump sites) — chosen over the targeted [`TrimClipCommand`] shape
/// because the undo target here is the nested typed model
/// (`ProjectFile -> Project -> Timeline -> tracks -> clips`), not a
/// flat shared `Vec`. Like `SubtitleSnapshotCommand`, every apply
/// raises a shared `touched` flag (see
/// [`touched_handle`](Self::touched_handle)) so an app-side restore
/// hook can copy the handle's markers back onto the typed model
/// only when a clip-marker step actually ran, never on clip-only
/// undo/redo steps.
///
/// # Index basis and staleness
///
/// `clip_index` is the clip's **flattened typed-timeline index**:
/// 0-based across every clip in `project.timeline.tracks`, in track
/// order, clips in track order within each track (the
/// `tracks.iter().flat_map(|t| t.clips.iter())` enumeration the app
/// already uses). It is a position, not a clip identity: if clips
/// are inserted, removed, or reordered before `clip_index` between
/// execute and a later undo/redo, the index may address a different
/// clip or fall out of range (see the index-staleness caveat on
/// [`TrimClipCommand`]; callers must invalidate/resync on structural
/// edits). An out-of-range index is a silent no-op in both
/// directions — never a panic.
///
/// # Absent-on-clear
///
/// `model::Clip.markers` serialises absent when `None` (its
/// `skip_serializing_if`), matching web's absent-on-clear
/// (`clipmarker/set` patches `undefined` when the list is empty).
/// Both snapshots are therefore normalised on construction *and* on
/// apply: an empty list is stored/applied as `None`, never
/// `Some(vec![])` — including a `before` captured from a clip whose
/// loaded markers were an explicit empty list, so undoing a clear
/// restores the pre-existing list (or absence) exactly.
pub struct ClipMarkersSnapshotCommand {
    /// Flattened typed-timeline index of the addressed clip (see
    /// the type docs).
    pub clip_index: usize,
    /// The clip's markers before the edit, captured from the
    /// project at construction (`None` when the clip had no markers
    /// or no clip sits at `clip_index`); applied by `undo`.
    pub before: Option<Vec<model::Marker>>,
    /// Whole replacement list; applied by `redo`. Normalised so an
    /// empty list is `None` (absent-on-clear).
    pub after: Option<Vec<model::Marker>>,
    /// Label shown for this command (see [`Undoable::label`]).
    pub label: String,
    project: Rc<RefCell<model::ProjectFile>>,
    touched: Rc<Cell<bool>>,
}

impl ClipMarkersSnapshotCommand {
    /// Snapshot command for the clip at flattened typed-timeline
    /// `clip_index` in `project`, capturing `before` as that clip's
    /// current `markers` (normalised absent-on-clear) and applying
    /// `after` on redo. The command owns a clone of `project`
    /// behind the shared handle undo/redo mutate (the
    /// `SubtitleSnapshotCommand` mirror pattern): read the result
    /// back via [`project_handle`](Self::project_handle), or use
    /// [`with_project`](Self::with_project) to supply a handle the
    /// caller keeps. The default label is `"Edit clip markers"`;
    /// override with [`with_label`](Self::with_label). Callers do
    /// not pre-apply the edit: [`CommandStack::execute`] calls
    /// `redo` once, applying `after`.
    pub fn new(
        project: &model::ProjectFile,
        clip_index: usize,
        after: Option<Vec<model::Marker>>,
    ) -> Self {
        Self::with_project(Rc::new(RefCell::new(project.clone())), clip_index, after)
    }

    /// Like [`new`](Self::new) but over a caller-supplied shared
    /// project handle (capturing `before` from the handle's current
    /// contents): the caller keeps its own clone to observe/apply
    /// undo/redo results, exactly as with [`SnapshotCommand`]'s
    /// target. The handle borrow here is a brief read at
    /// construction; callers must not hold it across undo/redo.
    pub fn with_project(
        project: Rc<RefCell<model::ProjectFile>>,
        clip_index: usize,
        after: Option<Vec<model::Marker>>,
    ) -> Self {
        let before = {
            let mut borrowed = project.borrow_mut();
            match typed_clip_at_mut(&mut *borrowed, clip_index) {
                Some(clip) => normalize_clip_markers(clip.markers.clone()),
                None => None,
            }
        };
        Self {
            clip_index,
            before,
            after: normalize_clip_markers(after),
            label: "Edit clip markers".to_string(),
            project,
            touched: Rc::new(Cell::new(false)),
        }
    }

    /// Override the label set by the constructors and return the
    /// command for chaining (mirrors
    /// [`MoveClipCommand::with_from_start_sec`]).
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// The shared project handle undo/redo mutate.
    pub fn project_handle(&self) -> &Rc<RefCell<model::ProjectFile>> {
        &self.project
    }

    /// Shared flag raised on every apply (the
    /// `SubtitleSnapshotCommand` touched pattern): clone the `Rc`
    /// before boxing the command into a [`CommandStack`] and read
    /// `get()`/`take()` it after undo/redo/history jumps to gate
    /// copying the handle's markers back onto the typed model.
    pub fn touched_handle(&self) -> &Rc<Cell<bool>> {
        &self.touched
    }

    fn apply_markers(&self, markers: &Option<Vec<model::Marker>>) {
        // Normalise on apply too, so direct writes to the pub
        // `before`/`after` fields cannot smuggle `Some(vec![])`
        // onto the clip (absent-on-clear, see the type docs).
        let markers = normalize_clip_markers(markers.clone());
        let mut borrowed = self.project.borrow_mut();
        if let Some(clip) = typed_clip_at_mut(&mut *borrowed, self.clip_index) {
            clip.markers = markers;
        }
        // Stale/out-of-range index: silent no-op on the clip (see
        // type docs), but the apply still happened from the stack's
        // point of view, so raise `touched` exactly like
        // `SubtitleSnapshotCommand` (the app-side copy-back then
        // re-checks range/identity and no-ops).
        self.touched.set(true);
    }
}

impl Undoable for ClipMarkersSnapshotCommand {
    fn undo(&mut self) {
        self.apply_markers(&self.before);
    }

    fn redo(&mut self) {
        self.apply_markers(&self.after);
    }

    fn label(&self) -> &str {
        &self.label
    }
}

/// Whole-list media-marker snapshot for one media-library item
/// (T3093; the media analogue of [`ClipMarkersSnapshotCommand`]):
/// `redo` writes [`after`](Self::after) onto the addressed item's
/// `markers`, `undo` writes [`before`](Self::before), each as an
/// absolute assignment mirroring the web master `clipmarker/set`
/// action (one undo step per add/edit/remove, always carrying the
/// whole replacement list). Like the clip command, it owns a clone
/// of a shared [`model::ProjectFile`] handle and raises a shared
/// `touched` flag (see [`touched_handle`](Self::touched_handle)) on
/// every apply, so an app-side restore hook can copy the handle's
/// markers back onto the typed model only when a media-marker step
/// actually ran, never on clip-only undo/redo steps. Unlike the
/// clip command it writes `MediaItem.markers` only — no clip's
/// `markers` is ever touched (a master edit is visible on every
/// instance of the media because it lives on the item).
///
/// # Resolution and staleness
///
/// The item is addressed by **media id** (`media_id` =
/// `MediaItem.id`), resolved as a `media_library.items` find by id
/// at construction and on every apply — a stable identity, not a
/// position, so reordering the library cannot stale it the way
/// structural edits can stale the clip command's flattened index.
/// An unknown/stale id is a silent no-op in both directions — never
/// a panic — and, exactly like the clip command, the apply still
/// raises `touched` (the app-side copy-back then re-checks identity
/// and no-ops).
///
/// # Absent-on-clear
///
/// `model::MediaItem.markers` serialises absent when `None` (its
/// `skip_serializing_if`), matching web's absent-on-clear. Both
/// snapshots are therefore normalised on construction *and* on
/// apply: an empty list is stored/applied as `None`, never
/// `Some(vec![])` — including a `before` captured from an item whose
/// loaded markers were an explicit empty list, so undoing a clear
/// restores the pre-existing list (or absence) exactly.
pub struct MediaMarkersSnapshotCommand {
    /// Id of the addressed media-library item (see the type docs).
    pub media_id: String,
    /// The item's markers before the edit, captured from the
    /// project at construction (`None` when the item had no markers
    /// or no item carries `media_id`); applied by `undo`.
    pub before: Option<Vec<model::Marker>>,
    /// Whole replacement list; applied by `redo`. Normalised so an
    /// empty list is `None` (absent-on-clear).
    pub after: Option<Vec<model::Marker>>,
    /// Label shown for this command (see [`Undoable::label`]).
    pub label: String,
    project: Rc<RefCell<model::ProjectFile>>,
    touched: Rc<Cell<bool>>,
}

impl MediaMarkersSnapshotCommand {
    /// Snapshot command for the media-library item `media_id` in
    /// `project`, capturing `before` as that item's current
    /// `markers` (normalised absent-on-clear) and applying `after`
    /// on redo. The command owns a clone of `project` behind the
    /// shared handle undo/redo mutate (mirroring
    /// [`ClipMarkersSnapshotCommand::new`]): read the result back
    /// via [`project_handle`](Self::project_handle), or use
    /// [`with_project`](Self::with_project) to supply a handle the
    /// caller keeps. The default label is `"Edit media markers"`;
    /// override with [`with_label`](Self::with_label). Callers do
    /// not pre-apply the edit: [`CommandStack::execute`] calls
    /// `redo` once, applying `after`.
    pub fn new(
        project: &model::ProjectFile,
        media_id: impl Into<String>,
        after: Option<Vec<model::Marker>>,
    ) -> Self {
        Self::with_project(Rc::new(RefCell::new(project.clone())), media_id, after)
    }

    /// Like [`new`](Self::new) but over a caller-supplied shared
    /// project handle (capturing `before` from the handle's current
    /// contents): the caller keeps its own clone to observe/apply
    /// undo/redo results, exactly as with [`SnapshotCommand`]'s
    /// target. The handle borrow here is a brief read at
    /// construction; callers must not hold it across undo/redo.
    pub fn with_project(
        project: Rc<RefCell<model::ProjectFile>>,
        media_id: impl Into<String>,
        after: Option<Vec<model::Marker>>,
    ) -> Self {
        let media_id = media_id.into();
        let before = {
            let mut borrowed = project.borrow_mut();
            match media_item_by_id_mut(&mut *borrowed, &media_id) {
                Some(item) => normalize_media_markers(item.markers.clone()),
                None => None,
            }
        };
        Self {
            media_id,
            before,
            after: normalize_media_markers(after),
            label: "Edit media markers".to_string(),
            project,
            touched: Rc::new(Cell::new(false)),
        }
    }

    /// Override the label set by the constructors and return the
    /// command for chaining (mirrors
    /// [`ClipMarkersSnapshotCommand::with_label`]).
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// The shared project handle undo/redo mutate.
    pub fn project_handle(&self) -> &Rc<RefCell<model::ProjectFile>> {
        &self.project
    }

    /// Shared flag raised on every apply (the
    /// [`ClipMarkersSnapshotCommand::touched_handle`] pattern): clone
    /// the `Rc` before boxing the command into a [`CommandStack`]
    /// and read `get()`/`take()` it after undo/redo/history jumps to
    /// gate copying the handle's markers back onto the typed model.
    pub fn touched_handle(&self) -> &Rc<Cell<bool>> {
        &self.touched
    }

    fn apply_markers(&self, markers: &Option<Vec<model::Marker>>) {
        // Normalise on apply too, so direct writes to the pub
        // `before`/`after` fields cannot smuggle `Some(vec![])`
        // onto the item (absent-on-clear, see the type docs).
        let markers = normalize_media_markers(markers.clone());
        let mut borrowed = self.project.borrow_mut();
        if let Some(item) = media_item_by_id_mut(&mut *borrowed, &self.media_id) {
            item.markers = markers;
        }
        // Stale/unknown id: silent no-op on the item (see type
        // docs), but the apply still happened from the stack's
        // point of view, so raise `touched` exactly like
        // `ClipMarkersSnapshotCommand` (the app-side copy-back then
        // re-checks identity and no-ops).
        self.touched.set(true);
    }
}

impl Undoable for MediaMarkersSnapshotCommand {
    fn undo(&mut self) {
        self.apply_markers(&self.before);
    }

    fn redo(&mut self) {
        self.apply_markers(&self.after);
    }

    fn label(&self) -> &str {
        &self.label
    }
}

/// Failure reported by [`CompoundCommand::execute`] when a child signals
/// an error via [`Undoable::redo_checked`]. The already-applied prefix
/// has been rolled back (best effort) by the time this is returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompoundError {
    /// Index of the child whose application failed.
    pub index: usize,
    /// [`Undoable::label`] of the failing child.
    pub label: String,
    /// Error message returned by the failing child's `redo_checked`. For
    /// a nested [`CompoundCommand`] this is the child's own
    /// `CompoundError` rendered with `Display`.
    pub message: String,
    /// Number of preceding children undone during rollback.
    pub rolled_back: usize,
}

impl std::fmt::Display for CompoundError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "compound child {} ({}) failed: {}; rolled back {} preceding command(s)",
            self.index, self.label, self.message, self.rolled_back
        )
    }
}

impl std::error::Error for CompoundError {}

/// Several [`Undoable`] commands treated as one stack entry.
///
/// Wiring to [`CommandStack`] (which has no `execute` on commands: it
/// applies via `redo`): `CommandStack::execute` calls
/// [`redo`](Undoable::redo) -> [`execute`](Self::execute), so children
/// run in order `0..n`; `CommandStack::undo` calls
/// [`undo`](Undoable::undo) -> children in reverse order
/// `n-1..0`; `CommandStack::redo` calls `redo` again -> children forward
/// once more. [`label`](Undoable::label) returns the group's own
/// `label`, so `peek_undo_label`/`peek_redo_label` show the group, not
/// an individual child. An empty compound is a no-op in both directions.
///
/// Failure atomicity: [`Undoable`] itself is infallible (`undo`/`redo`
/// return `()`), so the only error channel is the defaulted
/// [`Undoable::redo_checked`] hook. [`execute`](Self::execute) uses it:
/// if child `k` returns `Err`, children `k-1..0` are undone in reverse
/// order (best effort — `undo` has no error channel to verify success)
/// and a [`CompoundError`] is returned; the failing child itself is not
/// undone (cleaning up its own partial work is its responsibility) and
/// children after `k` are untouched. The trait `redo` used by the stack
/// runs the same checked path and discards the error after rollback,
/// because `CommandStack` cannot receive one — callers that need the
/// `Err` must call `execute` directly and withhold a failed compound
/// from the stack themselves.
pub struct CompoundCommand {
    /// Label shown for the whole group (see [`Undoable::label`]).
    pub label: String,
    /// Child commands, applied in order / undone in reverse order.
    pub commands: Vec<Box<dyn Undoable>>,
}

impl CompoundCommand {
    /// Group `commands` under `label`.
    pub fn new(label: impl Into<String>, commands: Vec<Box<dyn Undoable>>) -> Self {
        Self {
            label: label.into(),
            commands,
        }
    }

    /// Number of child commands in the group.
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    /// Whether the group has no children (applying it is a no-op).
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Apply (or re-apply) every child in order, with failure rollback.
    ///
    /// This is the checked form of [`Undoable::redo`] and the operation
    /// `CommandStack::execute`/`redo` ultimately perform. On failure of
    /// child `k` (via [`Undoable::redo_checked`]) the already-applied
    /// children `k-1..0` are undone in reverse order and a
    /// [`CompoundError`] is returned. An empty compound returns `Ok`.
    pub fn execute(&mut self) -> Result<(), CompoundError> {
        for index in 0..self.commands.len() {
            if let Err(message) = self.commands[index].redo_checked() {
                let label = self.commands[index].label().to_owned();
                // Best-effort rollback of the applied prefix, reverse order.
                for previous in self.commands[..index].iter_mut().rev() {
                    previous.undo();
                }
                return Err(CompoundError {
                    index,
                    label,
                    message,
                    rolled_back: index,
                });
            }
        }
        Ok(())
    }
}

impl Undoable for CompoundCommand {
    fn undo(&mut self) {
        for cmd in self.commands.iter_mut().rev() {
            cmd.undo();
        }
    }

    fn redo(&mut self) {
        // `CommandStack` path: apply forward via the checked path. A
        // failure has already been rolled back by `execute`; the error
        // is discarded because the infallible `redo` signature (and the
        // stack) have nowhere to report it. See the type docs.
        let _ = self.execute();
    }

    fn redo_checked(&mut self) -> Result<(), String> {
        // Compose with an enclosing compound's rollback: our own prefix
        // rollback happens inside `execute` before the error propagates.
        self.execute().map_err(|err| err.to_string())
    }

    fn label(&self) -> &str {
        &self.label
    }
}

/// Group `commands` under `label` as a single [`CompoundCommand`].
/// Equivalent to [`CompoundCommand::new`].
pub fn compound(
    label: impl Into<String>,
    commands: Vec<Box<dyn Undoable>>,
) -> CompoundCommand {
    CompoundCommand::new(label, commands)
}

/// Builder for [`CompoundCommand`]: push children one by one, then
/// [`build`](Self::build) into a single stack entry under `label`.
#[derive(Default)]
pub struct CommandGroup {
    /// Label for the built group (see [`Undoable::label`]). Empty
    /// when built via `Default`; prefer [`CommandGroup::new`].
    pub label: String,
    /// Children pushed so far, in application order.
    pub commands: Vec<Box<dyn Undoable>>,
}

impl CommandGroup {
    /// Start an empty group labelled `label`.
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            commands: Vec::new(),
        }
    }

    /// Append `cmd` (applied after all previously pushed commands).
    /// Returns `&mut Self` so pushes can be chained.
    pub fn push(&mut self, cmd: Box<dyn Undoable>) -> &mut Self {
        self.commands.push(cmd);
        self
    }

    /// Number of children pushed so far.
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    /// Whether no children have been pushed yet.
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Consume the builder and produce the grouped [`CompoundCommand`].
    pub fn build(self) -> CompoundCommand {
        CompoundCommand::new(self.label, self.commands)
    }
}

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
        Box::new(MoveClipCommand::new(clips.clone(), "c1", from, to, 0, 0))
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
    fn undo_redo_state_label_transitions() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        assert_eq!(stack.undo_redo_state_label(), "Undo: 0 · Redo: 0");

        stack.execute(move_c1(&clips, 0.0, 10.0));
        assert_eq!(stack.undo_redo_state_label(), "Undo: 1 · Redo: 0");

        stack.execute(move_c1(&clips, 10.0, 20.0));
        assert_eq!(stack.undo_redo_state_label(), "Undo: 2 · Redo: 0");

        assert!(stack.undo());
        assert_eq!(stack.undo_redo_state_label(), "Undo: 1 · Redo: 1");

        assert!(stack.undo());
        assert_eq!(stack.undo_redo_state_label(), "Undo: 0 · Redo: 2");

        assert!(stack.redo());
        assert_eq!(stack.undo_redo_state_label(), "Undo: 1 · Redo: 1");

        assert!(stack.redo());
        assert_eq!(stack.undo_redo_state_label(), "Undo: 2 · Redo: 0");
    }

    #[test]
    fn undo_redo_state_label_free_fn_delegates_to_method() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        // Empty: both forms agree on the zero state.
        assert_eq!(
            undo_redo_state_label(&stack),
            stack.undo_redo_state_label()
        );
        assert_eq!(undo_redo_state_label(&stack), "Undo: 0 · Redo: 0");

        // Non-empty: equality holds after executes and an undo.
        stack.execute(move_c1(&clips, 0.0, 10.0));
        stack.execute(move_c1(&clips, 10.0, 20.0));
        assert_eq!(
            undo_redo_state_label(&stack),
            stack.undo_redo_state_label()
        );
        assert_eq!(undo_redo_state_label(&stack), "Undo: 2 · Redo: 0");

        assert!(stack.undo());
        assert_eq!(
            undo_redo_state_label(&stack),
            stack.undo_redo_state_label()
        );
        assert_eq!(undo_redo_state_label(&stack), "Undo: 1 · Redo: 1");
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
        assert_eq!(stack.max_history(), DEFAULT_MAX_HISTORY);
        assert_eq!(DEFAULT_MAX_HISTORY, 200);
        assert_eq!(
            CommandStack::default().max_history(),
            DEFAULT_MAX_HISTORY,
            "Default must use the same bounded history as new()"
        );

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
    fn max_history_cap_three_of_five_undo_x3_then_empty() {
        let clips = demo_clips();
        let mut stack = CommandStack::with_capacity(3);
        assert_eq!(stack.max_history(), 3);
        assert_eq!(stack.capacity(), 3, "capacity() is the legacy alias");

        for i in 1..=5 {
            stack.execute(move_c1(&clips, (i - 1) as f64, i as f64));
        }
        assert_eq!(start_of(&clips, "c1"), 5.0);
        assert_eq!(stack.undo_len(), 3, "commands #1 and #2 must be evicted");

        // Exactly the three newest commands (#5, #4, #3) can be undone.
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 4.0);
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 3.0);
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 2.0);
        assert!(!stack.undo(), "fourth undo: oldest entries are gone");
        assert_eq!(start_of(&clips, "c1"), 2.0);
        assert!(!stack.can_undo());
        assert_eq!(stack.undo_len(), 0);
        assert_eq!(stack.redo_len(), 3);
    }

    #[test]
    fn set_max_history_shrink_evicts_oldest_and_clears_redo() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        for i in 1..=4 {
            stack.execute(move_c1(&clips, (i - 1) as f64, i as f64));
        }
        assert!(stack.undo()); // undo #4 (3->4); redo stack now holds #4.
        assert_eq!(start_of(&clips, "c1"), 3.0);
        assert_eq!(stack.undo_len(), 3);
        assert_eq!(stack.redo_len(), 1);

        stack.set_max_history(2);
        assert_eq!(stack.max_history(), 2);
        assert_eq!(stack.capacity(), 2, "legacy alias reflects the new cap");
        assert_eq!(stack.undo_len(), 2, "oldest undo entry evicted at once");
        assert_eq!(stack.redo_len(), 0, "changing the cap clears redo");
        assert!(!stack.can_redo());
        assert!(!stack.redo(), "cleared redo must not re-apply");
        assert_eq!(start_of(&clips, "c1"), 3.0, "set_max_history reverts nothing");

        // Retained entries are #3 (2->3) and #2 (1->2); #1 is gone.
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 2.0);
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 1.0);
        assert!(!stack.undo());
        assert_eq!(start_of(&clips, "c1"), 1.0);
    }

    #[test]
    fn set_max_history_growth_evicts_nothing_and_change_clears_redo() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        stack.execute(move_c1(&clips, 0.0, 10.0));
        stack.execute(move_c1(&clips, 10.0, 20.0));
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 10.0);
        assert_eq!(stack.redo_len(), 1);

        // Setting the cap to its current value is not a change.
        stack.set_max_history(DEFAULT_MAX_HISTORY);
        assert_eq!(stack.redo_len(), 1, "same-value set preserves redo");
        assert!(stack.redo());
        assert_eq!(start_of(&clips, "c1"), 20.0);

        // Growing is a change: redo is cleared, undo entries survive.
        assert!(stack.undo());
        assert_eq!(stack.redo_len(), 1);
        stack.set_max_history(DEFAULT_MAX_HISTORY + 1);
        assert_eq!(stack.max_history(), DEFAULT_MAX_HISTORY + 1);
        assert_eq!(stack.undo_len(), 1, "growing must not evict");
        assert_eq!(stack.redo_len(), 0, "a changed cap clears redo");
        assert!(!stack.can_redo());
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 0.0);
    }

    #[test]
    fn zero_max_history_is_unbounded() {
        // Construction with 0: nothing is ever evicted (not even at the
        // point where the default cap of 200 would have dropped #1).
        let clips = demo_clips();
        let mut stack = CommandStack::with_capacity(0);
        assert_eq!(stack.max_history(), 0);
        for i in 1..=205 {
            stack.execute(move_c1(&clips, (i - 1) as f64, i as f64));
        }
        assert_eq!(start_of(&clips, "c1"), 205.0);
        assert_eq!(stack.undo_len(), 205, "0 = unbounded, never evicts");
        while stack.undo() {}
        assert_eq!(start_of(&clips, "c1"), 0.0, "all the way back to the start");

        // Switching an existing capped stack to 0 must not evict what is
        // already retained (0 is unbounded, not a literal cap of zero),
        // and must disable eviction from then on.
        let clips = demo_clips();
        let mut capped = CommandStack::with_capacity(2);
        for i in 1..=3 {
            capped.execute(move_c1(&clips, (i - 1) as f64, i as f64));
        }
        assert_eq!(capped.undo_len(), 2);
        capped.set_capacity(0); // legacy alias, identical semantics
        assert_eq!(capped.max_history(), 0);
        assert_eq!(capped.undo_len(), 2, "switching to unbounded evicts nothing");
        for i in 4..=6 {
            capped.execute(move_c1(&clips, (i - 1) as f64, i as f64));
        }
        assert_eq!(capped.undo_len(), 5, "no eviction while unbounded");
        while capped.undo() {}
        // #1 fell to the old cap of 2; oldest retained is #2 (1->2).
        assert_eq!(start_of(&clips, "c1"), 1.0);
    }

    #[test]
    fn compound_counts_as_single_entry_under_cap() {
        let log = new_log();
        let mut stack = CommandStack::with_capacity(2);

        stack.execute(Box::new(compound(
            "g1",
            vec![recording("a", &log), recording("b", &log)],
        )));
        stack.execute(Box::new(compound(
            "g2",
            vec![recording("c", &log), recording("d", &log)],
        )));
        assert_eq!(stack.undo_len(), 2, "one entry per compound, not per child");
        stack.execute(Box::new(compound(
            "g3",
            vec![recording("e", &log), recording("f", &log)],
        )));
        assert_eq!(stack.undo_len(), 2, "cap counts compounds, so g1 is evicted whole");
        assert_eq!(stack.peek_undo_label(), Some("g3"));
        assert_eq!(
            entries(&log),
            [
                "redo:a", "redo:b", "redo:c", "redo:d", "redo:e", "redo:f",
            ]
        );

        // Two undos (one per retained compound) then empty: children of
        // the evicted g1 are never undone.
        assert!(stack.undo()); // g3, reversed
        assert!(stack.undo()); // g2, reversed
        assert!(!stack.undo(), "g1 was evicted as a single oldest entry");
        assert_eq!(
            entries(&log),
            [
                "redo:a", "redo:b", "redo:c", "redo:d", "redo:e", "redo:f", //
                "undo:f", "undo:e", "undo:d", "undo:c",
            ]
        );

        // Redo likewise walks compounds, one entry at a time. The redo
        // stack is LIFO: the undos above pushed g3 then g2, so redo pops
        // the most recently undone g2 first, then g3 — i.e. compounds
        // replay in their original chronological order (c,d before e,f),
        // with each compound's children forward again.
        assert!(stack.redo());
        assert!(stack.redo());
        assert!(!stack.redo());
        assert_eq!(
            entries(&log),
            [
                "redo:a", "redo:b", "redo:c", "redo:d", "redo:e", "redo:f", //
                "undo:f", "undo:e", "undo:d", "undo:c", //
                "redo:c", "redo:d", "redo:e", "redo:f",
            ]
        );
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
    fn clear_history_drops_both_stacks_and_total_len_without_reverting() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        stack.execute(move_c1(&clips, 0.0, 10.0));
        stack.execute(move_c1(&clips, 10.0, 20.0));
        assert!(stack.undo());
        assert_eq!(stack.undo_len(), 1);
        assert_eq!(stack.redo_len(), 1);
        assert_eq!(stack.history_total_len(), 2);

        stack.clear_history();

        assert_eq!(stack.undo_len(), 0);
        assert_eq!(stack.redo_len(), 0);
        assert_eq!(stack.history_total_len(), 0);
        assert!(!stack.can_undo());
        assert!(!stack.can_redo());
        assert!(!stack.undo() && !stack.redo());
        // Clearing drops history only: applied (post-undo) state stays.
        assert_eq!(start_of(&clips, "c1"), 10.0);
    }

    #[test]
    fn clear_redo_history_after_undo_drops_only_redo_branch() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        stack.execute(move_c1(&clips, 0.0, 10.0));
        stack.execute(move_c1(&clips, 10.0, 20.0));
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 10.0);
        assert_eq!((stack.undo_len(), stack.redo_len()), (1, 1));
        assert_eq!(stack.history_total_len(), 2);

        assert_eq!(stack.clear_redo_history(), 1, "one redo entry removed");

        assert_eq!(stack.redo_len(), 0);
        assert_eq!(stack.undo_len(), 1, "undo branch survives");
        assert_eq!(stack.history_total_len(), 1);
        assert!(stack.can_undo());
        assert!(!stack.can_redo());
        assert!(!stack.redo(), "dropped redo must not re-apply");
        assert_eq!(start_of(&clips, "c1"), 10.0);
        assert_eq!(
            stack.clear_redo_history(),
            0,
            "second clear removes nothing"
        );

        // The retained undo entry still walks back normally.
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 0.0);
    }

    #[test]
    fn move_command_direct_undo_redo_and_missing_clip() {
        let clips = demo_clips();
        let mut cmd = MoveClipCommand::new(clips.clone(), "c1", 0.0, 7.5, 0, 0);
        assert_eq!(cmd.label(), "Move clip c1");
        cmd.redo();
        assert_eq!(start_of(&clips, "c1"), 7.5);
        cmd.undo();
        assert_eq!(start_of(&clips, "c1"), 0.0);

        // A command for a clip that does not exist is a harmless no-op.
        let mut ghost = MoveClipCommand::new(clips.clone(), "ghost", 0.0, 9.0, 0, 0);
        ghost.redo();
        ghost.undo();
        assert_eq!(start_of(&clips, "c1"), 0.0);
        assert_eq!(start_of(&clips, "c2"), 100.0);
    }

    #[test]
    fn from_start_sec_roundtrip_via_new_with_from_and_builder() {
        // Index-addressed clips (ids are the decimal indices, as the
        // timeline app records them) for the `new_with_from` forms.
        let clips: SharedClips<Clip> = Rc::new(RefCell::new(vec![
            Clip::new("0", 1.0),
            Clip::new("1", 100.0),
        ]));

        // Generic `new_with_from(clips, from, to, from_track, to_track,
        // index, apply)`: records `from` into both fields, the tracks
        // into `from_track`/`to_track`, and the index into `clip_id`.
        let cmd = MoveClipCommand::<Clip>::new_with_from(
            clips.clone(),
            1.0,
            5.0,
            2,
            7,
            0,
            apply_clip_move,
        );
        assert_eq!(cmd.from_start_sec, 1.0);
        assert_eq!(cmd.from_start, 1.0, "alias kept equal at construction");
        assert_eq!(cmd.from_track, 2);
        assert_eq!(cmd.to_track, 7);
        assert_eq!(cmd.moved_clip_index(), Some(0));

        let mut stack = CommandStack::new();
        stack.execute(Box::new(cmd));
        assert_eq!(start_of(&clips, "0"), 5.0, "execute applies `to`");
        assert!(stack.undo());
        assert_eq!(
            start_of(&clips, "0"),
            1.0,
            "undo restores `from_start_sec`"
        );
        assert!(stack.redo());
        assert_eq!(start_of(&clips, "0"), 5.0);

        // The generic `new_with_from` again, plus the
        // `with_from_start_sec` builder updating both fields.
        let mut cmd = MoveClipCommand::<Clip>::new_with_from(
            clips.clone(),
            5.0,
            9.0,
            7,
            3,
            0,
            apply_clip_move,
        )
        .with_from_start_sec(2.5);
        assert_eq!(cmd.from_start_sec, 2.5);
        assert_eq!(cmd.from_start, 2.5, "builder updates the alias too");
        assert_eq!(cmd.from_track, 7);
        assert_eq!(cmd.to_track, 3);
        cmd.redo();
        assert_eq!(start_of(&clips, "0"), 9.0);
        cmd.undo();
        assert_eq!(start_of(&clips, "0"), 2.5, "undo applies the built `from`");

        // Plain `new()` also populates `from_start_sec` from its
        // `from_start` argument and stores the track arguments.
        let cmd = MoveClipCommand::new(clips.clone(), "1", 100.0, 42.0, 3, 5);
        assert_eq!(cmd.from_start_sec, 100.0);
        assert_eq!(cmd.from_start, 100.0);
        assert_eq!(cmd.from_track, 3);
        assert_eq!(cmd.to_track, 5);
    }

    #[test]
    fn moved_clip_index_parses_clip_id_and_stack_peeks_dispatch() {
        let clips = demo_clips();

        // Inherent parse: decimal index ids parse, everything the
        // timeline apply fn would reject does not.
        assert_eq!(
            MoveClipCommand::new(clips.clone(), "2", 0.0, 1.0, 0, 0).moved_clip_index(),
            Some(2)
        );
        assert_eq!(
            MoveClipCommand::new(clips.clone(), "2", 0.0, 1.0, 0, 0).clip_index(),
            Some(2)
        );
        for bad in ["c1", "nope", "-1", "", " 1", "99999999999999999999999"] {
            assert_eq!(
                MoveClipCommand::new(clips.clone(), bad, 0.0, 1.0, 0, 0).moved_clip_index(),
                None,
                "clip_id {bad:?} must not parse as an index"
            );
        }

        // Stack peeks dispatch through the trait object: read before
        // the pop, per the peek docs.
        let indexed: SharedClips<Clip> = Rc::new(RefCell::new(vec![
            Clip::new("0", 0.0),
            Clip::new("1", 10.0),
        ]));
        let mut stack = CommandStack::new();
        assert_eq!(stack.peek_undo_moved_clip_index(), None);
        assert_eq!(stack.peek_redo_moved_clip_index(), None);

        stack.execute(Box::new(MoveClipCommand::new(
            indexed.clone(),
            "1",
            10.0,
            20.0,
            0,
            0,
        )));
        assert_eq!(stack.peek_undo_moved_clip_index(), Some(1));
        assert_eq!(stack.peek_redo_moved_clip_index(), None);

        assert!(stack.undo());
        assert_eq!(stack.peek_undo_moved_clip_index(), None);
        assert_eq!(stack.peek_redo_moved_clip_index(), Some(1));

        assert!(stack.redo());
        assert_eq!(stack.peek_undo_moved_clip_index(), Some(1));
        assert_eq!(stack.peek_redo_moved_clip_index(), None);

        // Non-move commands inherit the trait default `None`, so the
        // peeks fall back to wholesale restore for them.
        let target: SharedClips<i32> = Rc::new(RefCell::new(vec![1, 2]));
        let mut stack = CommandStack::new();
        stack.execute(Box::new(snapshot_command(
            target.clone(),
            "snap",
            &[1, 2],
            &[3, 4],
        )));
        assert_eq!(stack.peek_undo_moved_clip_index(), None);
        assert!(stack.undo());
        assert_eq!(stack.peek_redo_moved_clip_index(), None);
    }

    #[test]
    fn peek_moved_clip_index_cross_track_move_targeted_sync_restores_track() {
        // T2220 added `from_track`/`to_track` to `MoveClipCommand`: a
        // cross-track move changes the clip's track as well as its
        // start, but `moved_clip_index` (and the stack peeks over it)
        // remain index-only dispatch — the caller syncs the ONE
        // peeked clip whole from the mirror, which carries the track
        // along. The demo `Clip` has no track field (see
        // `apply_clip_move`), so exercise this with the same local
        // marker type as `generic_with_apply_supports_custom_clip_type`,
        // recording clips under their decimal index ids.
        #[derive(Debug, Clone)]
        struct Marker {
            name: String,
            pos: f64,
            track: usize,
        }
        fn apply_marker(markers: &mut Vec<Marker>, name: &str, start: f64, track: usize) {
            if let Some(marker) = markers.iter_mut().find(|m| m.name == name) {
                marker.pos = start;
                marker.track = track;
            }
        }

        let mirror: SharedClips<Marker> = Rc::new(RefCell::new(vec![
            Marker {
                name: "0".to_string(),
                pos: 0.0,
                track: 0,
            },
            Marker {
                name: "1".to_string(),
                pos: 10.0,
                track: 1,
            },
        ]));
        let mut live = mirror.borrow().clone();
        let mut stack = CommandStack::new();

        // Cross-track move of clip 1: (pos 10, track 1) -> (pos 20, track 4).
        stack.execute(Box::new(MoveClipCommand::with_apply(
            mirror.clone(),
            "1",
            10.0,
            20.0,
            1,
            4,
            apply_marker,
        )));
        assert_eq!(mirror.borrow()[1].pos, 20.0, "execute applies `to_start`");
        assert_eq!(mirror.borrow()[1].track, 4, "execute applies `to_track`");
        // Bring live to the post-move state, then diverge live-only at
        // index 0: a targeted sync must leave that divergence alone,
        // where a wholesale mirror clone would clobber it.
        live[1] = mirror.borrow()[1].clone();
        live[0].pos = 999.0;

        // Peek (before the pop) still dispatches by index alone after
        // T2220, for both the moved index and the label.
        assert_eq!(stack.peek_undo_moved_clip_index(), Some(1));
        assert_eq!(stack.peek_redo_moved_clip_index(), None);
        assert_eq!(stack.peek_undo_label(), Some("Move clip 1"));

        let idx = stack.peek_undo_moved_clip_index().unwrap();
        assert!(stack.undo());
        assert_eq!(mirror.borrow()[1].track, 1, "undo restores `from_track`");
        let mirror_now = mirror.borrow().clone();
        assert!(sync_clip_from_timeline(&mut live, &mirror_now, idx));
        assert_eq!(live[1].pos, 10.0, "targeted sync restores start");
        assert_eq!(live[1].track, 1, "targeted sync restores track too");
        assert_eq!(live[0].pos, 999.0, "only the peeked index was synced");

        // Redo peek mirrors it, and redo re-applies the cross-track move.
        assert_eq!(stack.peek_redo_moved_clip_index(), Some(1));
        assert_eq!(stack.peek_undo_moved_clip_index(), None);
        assert!(stack.redo());
        assert_eq!(mirror.borrow()[1].track, 4, "redo re-applies `to_track`");
        let mirror_now = mirror.borrow().clone();
        assert!(sync_clip_from_timeline(&mut live, &mirror_now, 1));
        assert_eq!((live[1].pos, live[1].track), (20.0, 4));
        assert_eq!(live[0].pos, 999.0);

        // A track-only move (start unchanged) peeks identically: the
        // peek is index dispatch, independent of which fields changed.
        stack.execute(Box::new(MoveClipCommand::with_apply(
            mirror.clone(),
            "1",
            20.0,
            20.0,
            4,
            2,
            apply_marker,
        )));
        assert_eq!(mirror.borrow()[1].track, 2);
        assert_eq!(stack.peek_undo_moved_clip_index(), Some(1));
        assert!(stack.undo());
        assert_eq!(mirror.borrow()[1].pos, 20.0);
        assert_eq!(mirror.borrow()[1].track, 4, "undo of track-only move");
        assert!(stack.redo());
        assert_eq!(mirror.borrow()[1].track, 2);
    }

    #[test]
    fn sync_clip_from_timeline_changes_only_that_index() {
        let timeline = vec![
            Clip::new("a", 1.0),
            Clip::new("b", 2.0),
            Clip::new("c", 3.0),
        ];
        // Stale mirror: same ids, sentinel starts that must survive
        // everywhere except the synced index.
        let mut mirror = vec![
            Clip::new("a", 91.0),
            Clip::new("b", 92.0),
            Clip::new("c", 93.0),
        ];
        let sentinel_a = mirror[0].clone();
        let sentinel_c = mirror[2].clone();

        assert!(sync_clip_from_timeline(&mut mirror, &timeline, 1));

        assert_eq!(mirror[1], timeline[1], "synced index now mirrors live");
        assert_eq!(mirror[0], sentinel_a, "index below untouched");
        assert_eq!(mirror[2], sentinel_c, "index above untouched");
        assert_eq!(mirror.len(), timeline.len(), "length unchanged");
    }

    #[test]
    fn sync_clip_from_timeline_oob_is_false_and_untouched() {
        let timeline = vec![Clip::new("a", 1.0), Clip::new("b", 2.0)];

        // Index == len and far OOB, in a same-length mirror.
        let mut mirror = vec![Clip::new("a", 9.0), Clip::new("b", 8.0)];
        let before = mirror.clone();
        assert!(!sync_clip_from_timeline(&mut mirror, &timeline, 2));
        assert!(!sync_clip_from_timeline(&mut mirror, &timeline, 99));
        assert_eq!(mirror, before, "failed sync must not mutate the mirror");

        // In range for the timeline but past a shorter mirror.
        let mut short_mirror = vec![Clip::new("a", 9.0)];
        let before = short_mirror.clone();
        assert!(!sync_clip_from_timeline(&mut short_mirror, &timeline, 1));
        assert_eq!(short_mirror, before);

        // In range for the mirror but past a shorter timeline.
        let mut long_mirror = vec![
            Clip::new("a", 9.0),
            Clip::new("b", 8.0),
            Clip::new("c", 7.0),
        ];
        let before = long_mirror.clone();
        assert!(!sync_clip_from_timeline(&mut long_mirror, &timeline, 2));
        assert_eq!(long_mirror, before);
    }

    #[test]
    fn generic_with_apply_supports_custom_clip_type() {
        // A different clip-like item proves the fn-pointer decoupling:
        // only the data + apply fn differ, the command/stack are reused.
        // The apply fn records the `(start, track)` pair into the marker
        // itself, so execute/undo/redo show exactly which pair each
        // direction applied (track restores alongside start).
        #[derive(Debug)]
        struct Marker {
            name: String,
            pos: f64,
            track: usize,
        }
        fn apply_marker(markers: &mut Vec<Marker>, name: &str, start: f64, track: usize) {
            if let Some(marker) = markers.iter_mut().find(|m| m.name == name) {
                marker.pos = start;
                marker.track = track;
            }
        }

        let markers: SharedClips<Marker> = Rc::new(RefCell::new(vec![Marker {
            name: "m1".to_string(),
            pos: 3.0,
            track: 1,
        }]));
        let mut stack = CommandStack::new();
        stack.execute(Box::new(MoveClipCommand::with_apply(
            markers.clone(),
            "m1",
            3.0,
            42.0,
            1,
            4,
            apply_marker,
        )));
        assert_eq!(markers.borrow()[0].pos, 42.0);
        assert_eq!(markers.borrow()[0].track, 4, "execute applies `to_track`");
        assert!(stack.undo());
        assert_eq!(markers.borrow()[0].pos, 3.0);
        assert_eq!(
            markers.borrow()[0].track, 1,
            "undo restores `from_track`"
        );
        assert!(stack.redo());
        assert_eq!(markers.borrow()[0].pos, 42.0);
        assert_eq!(markers.borrow()[0].track, 4, "redo re-applies `to_track`");
    }

    // --- SnapshotCommand tests --------------------------------------------

    /// Fake `ApplySnapshotFn` for `Vec<i32>`: records each call by
    /// encoding the snapshot it received into the target itself,
    /// scaled by 10, instead of replacing verbatim. A plain fn
    /// pointer cannot capture a log (unlike the `Recording` test
    /// double for `Undoable`), so distinct before/after inputs show
    /// exactly which snapshot each apply call received.
    fn recording_apply(target: &mut Vec<i32>, snapshot: &[i32]) {
        target.clear();
        target.extend(snapshot.iter().map(|value| value * 10));
    }

    #[test]
    fn snapshot_new_with_custom_apply_records_snapshot_per_direction() {
        let target: SharedClips<i32> = Rc::new(RefCell::new(vec![1, 2]));
        let mut before = vec![1, 2];
        let mut after = vec![3, 4, 5];
        let mut cmd = SnapshotCommand::new(
            target.clone(),
            "scale snapshot",
            &before,
            &after,
            recording_apply,
        );
        assert_eq!(cmd.label(), "scale snapshot");
        assert!(Rc::ptr_eq(cmd.target(), &target));
        // Construction clones both snapshots: mutating the source
        // vecs afterwards must not leak into the command.
        before.push(99);
        after.push(99);
        assert_eq!(cmd.before, [1, 2]);
        assert_eq!(cmd.after, [3, 4, 5]);

        // redo applies `after` through the custom fn (scaled)...
        cmd.redo();
        assert_eq!(*target.borrow(), [30, 40, 50]);
        // ...and undo applies `before` through the same fn.
        cmd.undo();
        assert_eq!(*target.borrow(), [10, 20]);
        // Re-applying is absolute/idempotent.
        cmd.redo();
        assert_eq!(*target.borrow(), [30, 40, 50]);
    }

    #[test]
    fn snapshot_with_replace_end_to_end_via_stack() {
        // Trim-release shape: the live list is mutated unrecorded
        // during the drag; on release the snapshot command records
        // the finished trim so it becomes undoable.
        let target: SharedClips<i32> = Rc::new(RefCell::new(vec![1, 2, 3]));
        let before = vec![1, 2, 3];
        let mut after = vec![1, 2]; // the trim dropped the last item
        let cmd = SnapshotCommand::with_replace(
            target.clone(),
            "Trim release",
            &before,
            &after,
        );
        // with_replace also clones: source mutation cannot leak in.
        after.push(99);

        let mut stack = CommandStack::new();
        stack.execute(Box::new(cmd));
        assert_eq!(*target.borrow(), [1, 2], "execute applies `after`");
        assert_eq!(stack.peek_undo_label(), Some("Trim release"));
        assert!(stack.can_undo() && !stack.can_redo());

        assert!(stack.undo());
        assert_eq!(
            *target.borrow(),
            [1, 2, 3],
            "undo restores `before` whole"
        );
        assert_eq!(stack.peek_redo_label(), Some("Trim release"));

        assert!(stack.redo());
        assert_eq!(*target.borrow(), [1, 2], "redo re-applies `after` whole");

        assert!(stack.undo());
        assert_eq!(*target.borrow(), [1, 2, 3]);
        assert!(!stack.can_undo());
    }

    #[test]
    fn snapshot_command_free_fn_clears_to_empty_and_back() {
        let target: SharedClips<i32> = Rc::new(RefCell::new(vec![7, 8]));
        let before: &[i32] = &[7, 8];
        let after: &[i32] = &[];
        let mut stack = CommandStack::new();
        stack.execute(Box::new(snapshot_command(
            target.clone(),
            "Clear all",
            before,
            after,
        )));
        assert!(
            target.borrow().is_empty(),
            "empty snapshot clears the list"
        );
        assert_eq!(stack.peek_undo_label(), Some("Clear all"));

        assert!(stack.undo());
        assert_eq!(*target.borrow(), [7, 8]);

        assert!(stack.redo());
        assert!(target.borrow().is_empty());
    }

    #[test]
    fn replace_all_replaces_wholesale_including_length_changes() {
        let mut target = vec![1, 2, 3];
        replace_all(&mut target, &[9]);
        assert_eq!(target, [9]);
        replace_all(&mut target, &[4, 5, 6, 7]);
        assert_eq!(target, [4, 5, 6, 7]);
        replace_all(&mut target, &[]);
        assert!(target.is_empty());
        // Idempotent: the same snapshot again, the same result.
        replace_all(&mut target, &[4, 5]);
        replace_all(&mut target, &[4, 5]);
        assert_eq!(target, [4, 5]);
    }

    // --- TrimClipCommand tests --------------------------------------------

    /// Fake [`ApplyTrimFn`] for `Vec<i32>`: records each call by
    /// appending the `(clip_index, start * 10, duration * 10)` triple
    /// to the target itself. A plain fn pointer cannot capture a log
    /// (unlike the `Recording` test double for `Undoable`), so the
    /// target doubles as the log; its leading sentinel elements stay
    /// put, proving only the addressed index was targeted. Honours the
    /// apply-fn contract: an out-of-range index is a no-op.
    fn recording_trim_apply(clips: &mut Vec<i32>, clip_index: usize, start: f32, duration: f32) {
        if clips.get(clip_index).is_none() {
            return;
        }
        clips.push(clip_index as i32);
        clips.push((start * 10.0) as i32);
        clips.push((duration * 10.0) as i32);
    }

    #[test]
    fn trim_command_execute_undo_redo_via_stack_records_apply_calls() {
        let target: SharedClips<i32> = Rc::new(RefCell::new(vec![10, 20, 30]));
        let cmd = TrimClipCommand::new(
            target.clone(),
            1,
            (1.0, 9.0),
            (2.5, 4.0),
            recording_trim_apply,
        );
        assert_eq!(cmd.clip_index, 1);
        assert_eq!(cmd.before, (1.0, 9.0));
        assert_eq!(cmd.after, (2.5, 4.0));
        assert!(Rc::ptr_eq(cmd.clips(), &target));
        assert_eq!(cmd.label(), "Trim clip");

        let mut stack = CommandStack::new();
        // execute applies `after` (index 1, start 2.5, duration 4.0).
        stack.execute(Box::new(cmd));
        assert_eq!(*target.borrow(), [10, 20, 30, 1, 25, 40]);
        assert!(stack.can_undo() && !stack.can_redo());
        assert_eq!(stack.peek_undo_label(), Some("Trim clip"));

        // undo applies `before` (index 1, start 1.0, duration 9.0).
        assert!(stack.undo());
        assert_eq!(*target.borrow(), [10, 20, 30, 1, 25, 40, 1, 10, 90]);
        assert!(stack.can_redo());
        assert_eq!(stack.peek_redo_label(), Some("Trim clip"));

        // redo re-applies `after` absolutely (not a delta).
        assert!(stack.redo());
        assert_eq!(
            *target.borrow(),
            [10, 20, 30, 1, 25, 40, 1, 10, 90, 1, 25, 40]
        );

        assert!(stack.undo());
        assert_eq!(
            *target.borrow(),
            [10, 20, 30, 1, 25, 40, 1, 10, 90, 1, 25, 40, 1, 10, 90]
        );
        assert!(!stack.can_undo());
    }

    #[test]
    fn trim_command_with_apply_expanded_form_direct_undo_redo() {
        let target: SharedClips<i32> = Rc::new(RefCell::new(vec![7]));
        let mut cmd = TrimClipCommand::with_apply(
            target.clone(),
            0,
            0.0,
            5.0,
            3.0,
            2.0,
            recording_trim_apply,
        );
        assert_eq!(cmd.label(), "Trim clip");
        assert_eq!(cmd.before, (0.0, 5.0), "expanded args unpack into `before`");
        assert_eq!(cmd.after, (3.0, 2.0), "expanded args unpack into `after`");

        cmd.redo();
        assert_eq!(*target.borrow(), [7, 0, 30, 20]);
        cmd.undo();
        assert_eq!(*target.borrow(), [7, 0, 30, 20, 0, 0, 50]);
    }

    #[test]
    fn trim_command_out_of_range_index_is_noop_via_apply_contract() {
        // The command never indexes the vector itself; the fake apply
        // honours the contract (out-of-range = no-op), so execute /
        // undo / redo neither panic nor touch the target, while the
        // stack still records and walks the (no-op) entry normally.
        let target: SharedClips<i32> = Rc::new(RefCell::new(vec![10, 20]));
        let mut stack = CommandStack::new();
        stack.execute(Box::new(TrimClipCommand::new(
            target.clone(),
            99,
            (0.0, 1.0),
            (1.0, 2.0),
            recording_trim_apply,
        )));
        assert_eq!(*target.borrow(), [10, 20]);
        assert!(stack.can_undo());

        assert!(stack.undo());
        assert_eq!(*target.borrow(), [10, 20]);
        assert!(stack.redo());
        assert_eq!(*target.borrow(), [10, 20]);
    }

    // --- ClipMarkersSnapshotCommand tests (T3081) -------------------------

    /// One marker on the web wire shape (`Marker.time` in
    /// source-media seconds), built directly so the expected values
    /// below are exact.
    fn clip_marker(id: &str, time: f64, label: &str) -> model::Marker {
        model::Marker {
            id: id.to_string(),
            time,
            label: label.to_string(),
            color: "#3b82f6".to_string(),
            duration: None,
            comment: None,
            kind: None,
            author: None,
            status: None,
            replies: None,
            created_at: None,
            extra: Default::default(),
        }
    }

    /// Fixture project (inline JSON, the `model.rs` test idiom):
    /// track 1 holds clip-a (one existing marker) and clip-b (no
    /// `markers` key); track 2 holds clip-c. Flattened typed
    /// indices: clip-a = 0, clip-b = 1, clip-c = 2.
    fn clip_markers_fixture_project() -> model::ProjectFile {
        serde_json::from_str(
            r##"{
              "version": "1.2.0",
              "project": {
                "id": "p-test", "name": "Test project",
                "createdAt": 0, "modifiedAt": 0,
                "settings": {"width": 1920, "height": 1080, "frameRate": 30,
                             "sampleRate": 48000, "channels": 2},
                "mediaLibrary": {"items": []},
                "timeline": {
                  "duration": 5, "markers": [], "subtitles": [],
                  "masterAudioRack": {"effects": [], "volume": 1, "pan": 0},
                  "tracks": [
                    {
                      "id": "trk-1", "name": "Video", "type": "video",
                      "audioRack": {"effects": [], "volume": 0.9, "pan": -0.5},
                      "clips": [
                        {
                          "id": "clip-a", "mediaId": "media-a",
                          "trackId": "trk-1",
                          "startTime": 0, "duration": 2, "inPoint": 0, "outPoint": 2,
                          "effects": [], "audioEffects": [],
                          "transform": {"position": {"x": 0.5, "y": 0.5},
                                        "scale": {"x": 1, "y": 1}, "rotation": 0,
                                        "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1},
                          "volume": 1, "keyframes": [],
                          "markers": [{"id": "m-existing", "time": 1.25,
                                       "label": "Intro", "color": "#3b82f6"}]
                        },
                        {
                          "id": "clip-b", "mediaId": "media-b",
                          "trackId": "trk-1",
                          "startTime": 2, "duration": 2, "inPoint": 0, "outPoint": 2,
                          "effects": [], "audioEffects": [],
                          "transform": {"position": {"x": 0.5, "y": 0.5},
                                        "scale": {"x": 1, "y": 1}, "rotation": 0,
                                        "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1},
                          "volume": 1, "keyframes": []
                        }
                      ],
                      "transitions": [], "locked": false, "hidden": false,
                      "muted": false, "solo": false
                    },
                    {
                      "id": "trk-2", "name": "Audio", "type": "audio",
                      "audioRack": {"effects": [], "volume": 0.9, "pan": -0.5},
                      "clips": [
                        {
                          "id": "clip-c", "mediaId": "media-c",
                          "trackId": "trk-2",
                          "startTime": 0, "duration": 3, "inPoint": 0, "outPoint": 3,
                          "effects": [], "audioEffects": [],
                          "transform": {"position": {"x": 0.5, "y": 0.5},
                                        "scale": {"x": 1, "y": 1}, "rotation": 0,
                                        "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1},
                          "volume": 1, "keyframes": []
                        }
                      ],
                      "transitions": [], "locked": false, "hidden": false,
                      "muted": false, "solo": false
                    }
                  ]
                }
              }
            }"##,
        )
        .expect("clip-markers fixture project JSON must parse")
    }

    fn shared_clip_markers_fixture() -> Rc<RefCell<model::ProjectFile>> {
        Rc::new(RefCell::new(clip_markers_fixture_project()))
    }

    /// Markers of the clip at flattened typed `clip_index` in the
    /// shared fixture project (cloned out of the borrow).
    fn fixture_clip_markers(
        project: &Rc<RefCell<model::ProjectFile>>,
        clip_index: usize,
    ) -> Option<Vec<model::Marker>> {
        project
            .borrow()
            .project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .nth(clip_index)
            .expect("fixture clip index in range")
            .markers
            .clone()
    }

    #[test]
    fn clip_markers_snapshot_execute_undo_redo_round_trip_on_fixture() {
        let project = shared_clip_markers_fixture();
        let existing = clip_marker("m-existing", 1.25, "Intro");
        let added = clip_marker("m-added", 0.5, "Marker 2");
        let cmd = ClipMarkersSnapshotCommand::with_project(
            project.clone(),
            0,
            Some(vec![existing.clone(), added.clone()]),
        )
        .with_label("Add clip marker");
        assert_eq!(cmd.clip_index, 0);
        assert_eq!(
            cmd.before,
            Some(vec![existing.clone()]),
            "`before` captured from fixture clip-a at construction"
        );
        assert_eq!(cmd.after, Some(vec![existing.clone(), added.clone()]));
        assert_eq!(cmd.label(), "Add clip marker");

        let mut stack = CommandStack::new();
        // execute applies `after` onto clip-a only (web add shape).
        stack.execute(Box::new(cmd));
        assert_eq!(
            fixture_clip_markers(&project, 0),
            Some(vec![existing.clone(), added.clone()])
        );
        assert_eq!(fixture_clip_markers(&project, 1), None, "clip-b untouched");
        assert_eq!(fixture_clip_markers(&project, 2), None, "clip-c untouched");
        assert_eq!(stack.peek_undo_label(), Some("Add clip marker"));

        assert!(stack.undo());
        assert_eq!(fixture_clip_markers(&project, 0), Some(vec![existing.clone()]));
        assert_eq!(stack.peek_redo_label(), Some("Add clip marker"));

        assert!(stack.redo());
        assert_eq!(
            fixture_clip_markers(&project, 0),
            Some(vec![existing, added])
        );

        assert!(stack.undo());
        assert_eq!(
            fixture_clip_markers(&project, 0),
            Some(vec![clip_marker("m-existing", 1.25, "Intro")])
        );
        assert!(!stack.can_undo());
    }

    #[test]
    fn clip_markers_snapshot_flattened_index_addresses_second_track() {
        // Flattened index 2 is track 2's first clip (clip-c): the
        // index basis crosses track boundaries in track order.
        let project = shared_clip_markers_fixture();
        let marker = clip_marker("m-c", 3.0, "Marker 1");
        let mut stack = CommandStack::new();
        stack.execute(Box::new(ClipMarkersSnapshotCommand::with_project(
            project.clone(),
            2,
            Some(vec![marker.clone()]),
        )));
        assert_eq!(fixture_clip_markers(&project, 2), Some(vec![marker.clone()]));
        assert_eq!(
            fixture_clip_markers(&project, 0),
            Some(vec![clip_marker("m-existing", 1.25, "Intro")]),
            "clip-a untouched"
        );
        assert!(stack.undo());
        assert_eq!(
            fixture_clip_markers(&project, 2),
            None,
            "undo restores clip-c's absent markers"
        );
        assert!(stack.redo());
        assert_eq!(fixture_clip_markers(&project, 2), Some(vec![marker]));
    }

    #[test]
    fn clip_markers_snapshot_absent_on_clear() {
        // Web `clipmarker/set` patches `undefined` when the list is
        // empty: `Some(vec![])` must normalise to `None` (absent),
        // never land on the clip as `Some(vec![])`.
        let project = shared_clip_markers_fixture();
        let cmd =
            ClipMarkersSnapshotCommand::with_project(project.clone(), 0, Some(vec![]));
        assert_eq!(cmd.after, None, "empty replacement stored as absent");
        assert_eq!(
            cmd.before,
            Some(vec![clip_marker("m-existing", 1.25, "Intro")])
        );

        let mut stack = CommandStack::new();
        stack.execute(Box::new(cmd));
        assert_eq!(
            fixture_clip_markers(&project, 0),
            None,
            "cleared clip has absent markers, not Some([])"
        );

        assert!(stack.undo());
        assert_eq!(
            fixture_clip_markers(&project, 0),
            Some(vec![clip_marker("m-existing", 1.25, "Intro")]),
            "undo of the clear restores the prior list"
        );

        assert!(stack.redo());
        assert_eq!(fixture_clip_markers(&project, 0), None);
    }

    #[test]
    fn clip_markers_snapshot_new_captures_before_from_project_ref() {
        // The `(&ProjectFile, clip_index, after)` constructor: the
        // command owns a clone behind its handle, so the source
        // fixture is untouched and results read back via
        // `project_handle`.
        let fixture = clip_markers_fixture_project();
        let marker = clip_marker("m-c", 3.0, "Marker 1");
        let mut cmd = ClipMarkersSnapshotCommand::new(
            &fixture,
            2,
            Some(vec![marker.clone()]),
        );
        assert_eq!(cmd.before, None, "clip-c has no `markers` key in the fixture");
        assert_eq!(cmd.label(), "Edit clip markers", "default label");
        assert!(
            !cmd.touched_handle().get(),
            "`touched` stays clear until the first apply"
        );

        cmd.redo();
        assert!(
            cmd.touched_handle().get(),
            "every apply raises `touched` (subtitle pattern)"
        );
        assert_eq!(
            fixture_clip_markers(cmd.project_handle(), 2),
            Some(vec![marker.clone()])
        );
        cmd.undo();
        assert_eq!(fixture_clip_markers(cmd.project_handle(), 2), None);
        assert_eq!(
            fixture.project.timeline.tracks[1].clips[0].markers,
            None,
            "source fixture untouched (command owns its clone)"
        );
    }

    #[test]
    fn clip_markers_snapshot_stale_index_is_noop_not_panic() {
        let project = shared_clip_markers_fixture();
        let untouched = project.borrow().clone();

        let mut stack = CommandStack::new();
        stack.execute(Box::new(ClipMarkersSnapshotCommand::with_project(
            project.clone(),
            99,
            Some(vec![clip_marker("m-x", 0.0, "Marker 1")]),
        )));
        assert_eq!(
            *project.borrow(),
            untouched,
            "execute with a stale index touches nothing"
        );
        assert!(stack.can_undo(), "the no-op entry is still recorded");

        assert!(stack.undo());
        assert_eq!(*project.borrow(), untouched);
        assert!(stack.redo());
        assert_eq!(*project.borrow(), untouched);
    }

    // --- MediaMarkersSnapshotCommand tests (T3093) ------------------------

    /// Fixture project for the media analogue: the clip-markers
    /// fixture's timeline (clip-a carries its own marker; clip-b /
    /// clip-c carry none) plus a three-item media library — media-a
    /// with one master marker, media-b with no `markers` key, and
    /// media-c with one master marker — so resolution by id (not
    /// position) and untouched neighbours/clips are observable.
    fn media_markers_fixture_project() -> model::ProjectFile {
        let mut project = clip_markers_fixture_project();
        project.project.media_library.items = serde_json::from_str(
            r##"[
              {"id": "media-a", "name": "a.mp4", "type": "video",
               "markers": [{"id": "m-a", "time": 1.25, "label": "Intro",
                            "color": "#3b82f6"}]},
              {"id": "media-b", "name": "b.mp4", "type": "video"},
              {"id": "media-c", "name": "c.mp4", "type": "video",
               "markers": [{"id": "m-c", "time": 3.0, "label": "Marker 1",
                            "color": "#3b82f6"}]}
            ]"##,
        )
        .expect("media-markers fixture items JSON must parse");
        project
    }

    fn shared_media_markers_fixture() -> Rc<RefCell<model::ProjectFile>> {
        Rc::new(RefCell::new(media_markers_fixture_project()))
    }

    /// Markers of the media item `media_id` in the shared fixture
    /// project (cloned out of the borrow).
    fn fixture_media_markers(
        project: &Rc<RefCell<model::ProjectFile>>,
        media_id: &str,
    ) -> Option<Vec<model::Marker>> {
        project
            .borrow()
            .project
            .media_library
            .items
            .iter()
            .find(|item| item.id == media_id)
            .expect("fixture media id in range")
            .markers
            .clone()
    }

    #[test]
    fn media_markers_snapshot_execute_undo_redo_round_trip_on_fixture() {
        // Delete shape (the T3090 gap): clearing media-c's sole
        // master marker applies as absent-on-clear `None`, undo
        // restores the list, redo re-deletes. media-c is the third
        // library item, so this also pins resolution by id.
        let project = shared_media_markers_fixture();
        let existing = clip_marker("m-c", 3.0, "Marker 1");
        let cmd = MediaMarkersSnapshotCommand::with_project(project.clone(), "media-c", None)
            .with_label("Delete media marker");
        assert_eq!(cmd.media_id, "media-c");
        assert_eq!(
            cmd.before,
            Some(vec![existing.clone()]),
            "`before` captured from media-c at construction"
        );
        assert_eq!(cmd.after, None);
        assert_eq!(cmd.label(), "Delete media marker");

        let mut stack = CommandStack::new();
        // execute applies `after` onto media-c only (web delete shape).
        stack.execute(Box::new(cmd));
        assert_eq!(
            fixture_media_markers(&project, "media-c"),
            None,
            "deleted master list is absent, not Some([])"
        );
        assert_eq!(
            fixture_media_markers(&project, "media-a"),
            Some(vec![clip_marker("m-a", 1.25, "Intro")]),
            "media-a untouched"
        );
        assert_eq!(fixture_media_markers(&project, "media-b"), None, "media-b untouched");
        assert_eq!(
            fixture_clip_markers(&project, 0),
            Some(vec![clip_marker("m-existing", 1.25, "Intro")]),
            "clip markers untouched: the media command writes MediaItem.markers only"
        );
        assert_eq!(
            fixture_clip_markers(&project, 2),
            None,
            "clip-c (media-c's instance) untouched"
        );
        assert_eq!(stack.peek_undo_label(), Some("Delete media marker"));

        assert!(stack.undo());
        assert_eq!(
            fixture_media_markers(&project, "media-c"),
            Some(vec![existing.clone()])
        );
        assert_eq!(stack.peek_redo_label(), Some("Delete media marker"));

        assert!(stack.redo());
        assert_eq!(fixture_media_markers(&project, "media-c"), None);

        assert!(stack.undo());
        assert_eq!(
            fixture_media_markers(&project, "media-c"),
            Some(vec![clip_marker("m-c", 3.0, "Marker 1")])
        );
        assert!(!stack.can_undo());
    }

    #[test]
    fn media_markers_snapshot_absent_on_clear() {
        // Absent-on-clear, mirroring the clip command: an explicit
        // empty replacement list normalises to `None` at
        // construction and lands on the item as `None`.
        let project = shared_media_markers_fixture();
        let cmd =
            MediaMarkersSnapshotCommand::with_project(project.clone(), "media-a", Some(vec![]));
        assert_eq!(cmd.after, None, "empty replacement stored as absent");
        assert_eq!(
            cmd.before,
            Some(vec![clip_marker("m-a", 1.25, "Intro")])
        );

        let mut stack = CommandStack::new();
        stack.execute(Box::new(cmd));
        assert_eq!(
            fixture_media_markers(&project, "media-a"),
            None,
            "cleared item has absent markers, not Some([])"
        );

        assert!(stack.undo());
        assert_eq!(
            fixture_media_markers(&project, "media-a"),
            Some(vec![clip_marker("m-a", 1.25, "Intro")]),
            "undo of the clear restores the prior list"
        );

        assert!(stack.redo());
        assert_eq!(fixture_media_markers(&project, "media-a"), None);
    }

    #[test]
    fn media_markers_snapshot_new_captures_before_from_project_ref() {
        // The `(&ProjectFile, media_id, after)` constructor: the
        // command owns a clone behind its handle, so the source
        // fixture is untouched and results read back via
        // `project_handle`. An owned `String` media id is accepted
        // (`impl Into<String>`, like the clip command's label).
        let fixture = media_markers_fixture_project();
        let marker = clip_marker("m-b", 0.5, "Marker 2");
        let mut cmd = MediaMarkersSnapshotCommand::new(
            &fixture,
            "media-b".to_string(),
            Some(vec![marker.clone()]),
        );
        assert_eq!(cmd.media_id, "media-b");
        assert_eq!(cmd.before, None, "media-b has no `markers` key in the fixture");
        assert_eq!(cmd.label(), "Edit media markers", "default label");
        assert!(
            !cmd.touched_handle().get(),
            "`touched` stays clear until the first apply"
        );

        cmd.redo();
        assert!(
            cmd.touched_handle().get(),
            "every apply raises `touched` (clip-marker pattern)"
        );
        assert_eq!(
            fixture_media_markers(cmd.project_handle(), "media-b"),
            Some(vec![marker.clone()])
        );
        cmd.undo();
        assert_eq!(fixture_media_markers(cmd.project_handle(), "media-b"), None);
        assert_eq!(
            fixture
                .project
                .media_library
                .items
                .iter()
                .find(|item| item.id == "media-b")
                .expect("fixture media-b in range")
                .markers,
            None,
            "source fixture untouched (command owns its clone)"
        );
    }

    #[test]
    fn media_markers_snapshot_stale_id_is_noop_not_panic() {
        let project = shared_media_markers_fixture();
        let untouched = project.borrow().clone();

        let cmd = MediaMarkersSnapshotCommand::with_project(
            project.clone(),
            "media-missing",
            Some(vec![clip_marker("m-x", 0.0, "Marker 1")]),
        );
        assert_eq!(cmd.media_id, "media-missing");
        assert_eq!(
            cmd.before, None,
            "no item carries the stale id at construction"
        );
        let touched = cmd.touched_handle().clone();

        let mut stack = CommandStack::new();
        stack.execute(Box::new(cmd));
        assert_eq!(
            *project.borrow(),
            untouched,
            "execute with a stale id touches nothing"
        );
        assert!(
            touched.get(),
            "a stale-id apply still raises `touched` (clip pattern; the \
             app-side copy-back re-checks identity and no-ops)"
        );
        assert!(stack.can_undo(), "the no-op entry is still recorded");

        assert!(stack.undo());
        assert_eq!(*project.borrow(), untouched);
        assert!(stack.redo());
        assert_eq!(*project.borrow(), untouched);
    }

    // --- CompoundCommand test doubles -------------------------------------

    type Log = Rc<RefCell<Vec<String>>>;

    fn new_log() -> Log {
        Rc::new(RefCell::new(Vec::new()))
    }

    fn entries(log: &Log) -> Vec<String> {
        log.borrow().clone()
    }

    /// Records `redo:<name>` / `undo:<name>` into a shared log. The
    /// `failing` variant instead logs `redo-fail:<name>` and returns
    /// `Err` from `redo_checked` (its plain `redo` still succeeds, which
    /// is exactly why the checked hook exists).
    struct Recording {
        name: &'static str,
        log: Log,
        fail_on_redo: bool,
    }

    impl Recording {
        fn new(name: &'static str, log: &Log) -> Self {
            Self {
                name,
                log: log.clone(),
                fail_on_redo: false,
            }
        }

        fn failing(name: &'static str, log: &Log) -> Self {
            Self {
                fail_on_redo: true,
                ..Self::new(name, log)
            }
        }
    }

    impl Undoable for Recording {
        fn undo(&mut self) {
            self.log.borrow_mut().push(format!("undo:{}", self.name));
        }

        fn redo(&mut self) {
            self.log.borrow_mut().push(format!("redo:{}", self.name));
        }

        fn redo_checked(&mut self) -> Result<(), String> {
            if self.fail_on_redo {
                self.log
                    .borrow_mut()
                    .push(format!("redo-fail:{}", self.name));
                Err(format!("{} failed", self.name))
            } else {
                self.redo();
                Ok(())
            }
        }

        fn label(&self) -> &str {
            self.name
        }
    }

    fn recording(name: &'static str, log: &Log) -> Box<dyn Undoable> {
        Box::new(Recording::new(name, log))
    }

    fn recording_failing(name: &'static str, log: &Log) -> Box<dyn Undoable> {
        Box::new(Recording::failing(name, log))
    }

    #[test]
    fn compound_group_execute_undo_redo_order_via_stack() {
        let log = new_log();
        let mut group = CommandGroup::new("trio");
        group.push(recording("a", &log));
        group.push(recording("b", &log));
        group.push(recording("c", &log));
        assert_eq!(group.len(), 3);
        assert!(!group.is_empty());

        // stack.execute applies via redo(): children forward, one entry.
        let mut stack = CommandStack::new();
        stack.execute(Box::new(group.build()));
        assert_eq!(entries(&log), ["redo:a", "redo:b", "redo:c"]);
        assert_eq!(stack.undo_len(), 1, "group is a single stack entry");
        assert_eq!(stack.peek_undo_label(), Some("trio"));

        // stack.undo reverses children in reverse order.
        assert!(stack.undo());
        assert_eq!(
            entries(&log),
            [
                "redo:a", "redo:b", "redo:c", //
                "undo:c", "undo:b", "undo:a",
            ]
        );
        assert_eq!(stack.peek_redo_label(), Some("trio"));

        // stack.redo re-applies children forward again.
        assert!(stack.redo());
        assert_eq!(
            entries(&log),
            [
                "redo:a", "redo:b", "redo:c", //
                "undo:c", "undo:b", "undo:a", //
                "redo:a", "redo:b", "redo:c",
            ]
        );
        assert_eq!(stack.peek_undo_label(), Some("trio"));
    }

    #[test]
    fn compound_execute_undo_redo_direct_and_free_fn() {
        let log = new_log();
        let mut cmd = compound(
            "pair",
            vec![recording("a", &log), recording("b", &log)],
        );
        assert_eq!(cmd.label(), "pair");
        assert_eq!(cmd.len(), 2);
        assert!(!cmd.is_empty());

        // Direct checked execute: forward order.
        cmd.execute().unwrap();
        assert_eq!(entries(&log), ["redo:a", "redo:b"]);

        // Trait undo: reverse order.
        cmd.undo();
        assert_eq!(
            entries(&log),
            ["redo:a", "redo:b", "undo:b", "undo:a"]
        );

        // Trait redo (the stack's re-apply path): forward again.
        cmd.redo();
        assert_eq!(
            entries(&log),
            [
                "redo:a", "redo:b", //
                "undo:b", "undo:a", //
                "redo:a", "redo:b",
            ]
        );
    }

    #[test]
    fn compound_mid_failure_rolls_back_prefix_and_returns_err() {
        let log = new_log();
        let mut cmd = CompoundCommand::new(
            "doomed",
            vec![
                recording("a", &log),
                recording("b", &log),
                recording_failing("c", &log),
                recording("d", &log),
            ],
        );

        let err = cmd.execute().unwrap_err();
        assert_eq!(err.index, 2);
        assert_eq!(err.label, "c");
        assert_eq!(err.message, "c failed");
        assert_eq!(err.rolled_back, 2);
        // Prefix rolled back in reverse; failing child not undone; "d"
        // (after the failure) never touched.
        assert_eq!(
            entries(&log),
            ["redo:a", "redo:b", "redo-fail:c", "undo:b", "undo:a"]
        );
    }

    #[test]
    fn compound_nested_failure_rolls_back_both_levels() {
        let log = new_log();
        let inner = compound(
            "inner",
            vec![recording("b", &log), recording_failing("c", &log)],
        );
        let mut outer = compound(
            "outer",
            vec![recording("a", &log), Box::new(inner)],
        );

        let err = outer.execute().unwrap_err();
        assert_eq!(err.index, 1);
        assert_eq!(err.label, "inner");
        assert_eq!(err.rolled_back, 1);
        assert!(
            err.message.contains("child 1 (c)"),
            "nested error propagates in message: {}",
            err.message
        );
        // Inner prefix ("b") rolled back first, then outer prefix ("a").
        assert_eq!(
            entries(&log),
            ["redo:a", "redo:b", "redo-fail:c", "undo:b", "undo:a"]
        );
    }

    #[test]
    fn compound_empty_is_a_noop() {
        let log = new_log();
        let mut cmd = compound("empty", vec![]);
        assert!(cmd.is_empty());
        assert_eq!(cmd.len(), 0);
        assert_eq!(cmd.label(), "empty");
        assert!(cmd.execute().is_ok());
        cmd.redo();
        cmd.undo();
        assert!(entries(&log).is_empty());

        // Via the stack it still counts as one (no-op) entry labelled
        // "empty", and undo/redo succeed without touching anything.
        let mut stack = CommandStack::new();
        stack.execute(Box::new(compound("empty", vec![])));
        assert_eq!(stack.peek_undo_label(), Some("empty"));
        assert!(stack.undo());
        assert_eq!(stack.peek_redo_label(), Some("empty"));
        assert!(stack.redo());
        assert!(entries(&log).is_empty());
    }

    // --- History panel projection / jump (T1657) ---------------------------

    #[test]
    fn history_entries_empty_stack_and_labels() {
        let mut stack = CommandStack::new();
        assert_eq!(stack.history_entries(), Vec::<HistoryEntry>::new());
        assert_eq!(stack.history_labels(), Vec::<String>::new());
        // No entry to jump to, but cursor 0 (current undo_len) is a
        // valid no-op target for jump_to.
        assert!(!stack.jump_to_history_index(0));
        assert!(stack.jump_to(0));
        assert!(!stack.jump_to(1));
    }

    #[test]
    fn history_entries_combined_order_current_marker_and_labels() {
        let log = new_log();
        let mut stack = CommandStack::new();
        stack.execute(recording("a", &log));
        stack.execute(recording("b", &log));
        stack.execute(recording("c", &log));

        // All applied: only the last undo entry is current.
        assert_eq!(
            stack.history_entries(),
            [
                HistoryEntry {
                    label: "a".to_owned(),
                    is_current: false,
                    index: 0,
                },
                HistoryEntry {
                    label: "b".to_owned(),
                    is_current: false,
                    index: 1,
                },
                HistoryEntry {
                    label: "c".to_owned(),
                    is_current: true,
                    index: 2,
                },
            ]
        );
        assert_eq!(stack.history_labels(), ["a", "b", "c"]);

        // Undo c then b: redo vec is [c, b], so the combined list must
        // re-reverse it into re-apply order [b, c] after the applied
        // [a]; the cursor (undo_len = 1) marks a current.
        assert!(stack.undo());
        assert!(stack.undo());
        assert_eq!(stack.undo_len(), 1);
        assert_eq!(stack.redo_len(), 2);
        let entries = stack.history_entries();
        assert_eq!(
            entries.iter().map(|e| e.label.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"],
            "redo entries follow in the order redo() re-applies them"
        );
        assert_eq!(
            entries.iter().map(|e| e.index).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert_eq!(
            entries
                .iter()
                .map(|e| e.is_current)
                .collect::<Vec<_>>(),
            [true, false, false],
            "last applied entry is current; b/c are the redoable future"
        );
        assert_eq!(stack.history_labels(), ["a", "b", "c"]);

        // Undo everything: no entry is current (cursor before the
        // first entry), but the combined list is unchanged.
        assert!(stack.undo());
        let entries = stack.history_entries();
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().all(|e| !e.is_current));

        // A compound is one history entry carrying the group label.
        let mut stack = CommandStack::new();
        stack.execute(Box::new(compound(
            "pair",
            vec![recording("x", &log), recording("y", &log)],
        )));
        assert_eq!(
            stack.history_entries(),
            [HistoryEntry {
                label: "pair".to_owned(),
                is_current: true,
                index: 0,
            }]
        );
    }

    #[test]
    fn current_history_label_and_redo_branch_labels_transitions() {
        let log = new_log();
        let mut stack = CommandStack::new();

        // Empty history: no current entry, no redo branch.
        assert_eq!(stack.current_history_label(), None);
        assert_eq!(stack.redo_branch_labels(), Vec::<String>::new());

        // Each execute moves the cursor onto the newly applied entry;
        // with nothing undone the redo branch stays empty.
        stack.execute(recording("a", &log));
        assert_eq!(stack.current_history_label(), Some("a".to_string()));
        assert_eq!(stack.redo_branch_labels(), Vec::<String>::new());
        stack.execute(recording("b", &log));
        stack.execute(recording("c", &log));
        assert_eq!(stack.current_history_label(), Some("c".to_string()));
        assert_eq!(stack.redo_branch_labels(), Vec::<String>::new());

        // Undo: current retreats one entry per step and the entries
        // past it become the redo branch, in re-apply order ([b, c]
        // after undoing twice — not the redo vec's [c, b]).
        assert!(stack.undo());
        assert_eq!(stack.current_history_label(), Some("b".to_string()));
        assert_eq!(stack.redo_branch_labels(), ["c"]);
        assert!(stack.undo());
        assert_eq!(stack.current_history_label(), Some("a".to_string()));
        assert_eq!(stack.redo_branch_labels(), ["b", "c"]);

        // Undo everything: no entry is current, and every entry is
        // the redoable future.
        assert!(stack.undo());
        assert_eq!(stack.current_history_label(), None);
        assert_eq!(stack.redo_branch_labels(), ["a", "b", "c"]);

        // Redo walks the cursor forward again, draining the branch.
        assert!(stack.redo());
        assert_eq!(stack.current_history_label(), Some("a".to_string()));
        assert_eq!(stack.redo_branch_labels(), ["b", "c"]);
        assert!(stack.redo());
        assert!(stack.redo());
        assert_eq!(stack.current_history_label(), Some("c".to_string()));
        assert_eq!(stack.redo_branch_labels(), Vec::<String>::new());

        // A diverging execute from a mid-history cursor clears the
        // redo branch (execute clears the redo stack) and lands on
        // the new entry.
        assert!(stack.undo());
        assert_eq!(stack.redo_branch_labels(), ["c"]);
        stack.execute(recording("d", &log));
        assert_eq!(stack.current_history_label(), Some("d".to_string()));
        assert_eq!(stack.redo_branch_labels(), Vec::<String>::new());
        assert_eq!(stack.history_labels(), ["a", "b", "d"]);
    }

    #[test]
    fn stack_contains_label_and_stack_label_count_execute_duplicates() {
        let log = new_log();
        let mut stack = CommandStack::new();

        // Empty history: nothing matches, blank queries included.
        assert!(!stack_contains_label(&stack, "trim"));
        assert_eq!(stack_label_count(&stack, "trim"), 0);
        assert!(!stack_contains_label(&stack, ""));
        assert!(!stack_contains_label(&stack, "   "));
        assert_eq!(stack_label_count(&stack, "   "), 0);

        // Duplicate labels via execute: each occurrence counts.
        stack.execute(recording("trim", &log));
        stack.execute(recording("move", &log));
        stack.execute(recording("trim", &log));
        assert!(stack_contains_label(&stack, "trim"));
        assert_eq!(stack_label_count(&stack, "trim"), 2);
        assert!(stack_contains_label(&stack, "move"));
        assert_eq!(stack_label_count(&stack, "move"), 1);
        assert!(!stack_contains_label(&stack, "split"));
        assert_eq!(stack_label_count(&stack, "split"), 0);

        // The query is trimmed before matching exactly.
        assert!(stack_contains_label(&stack, "  trim  "));
        assert_eq!(stack_label_count(&stack, "\ttrim\n"), 2);
        assert!(!stack_contains_label(&stack, "TRIM"));
        assert_eq!(stack_label_count(&stack, "TRIM"), 0);

        // Blank queries never match.
        assert!(!stack_contains_label(&stack, ""));
        assert!(!stack_contains_label(&stack, "  "));
        assert_eq!(stack_label_count(&stack, ""), 0);
        assert_eq!(stack_label_count(&stack, "  "), 0);

        // Undoing the second "trim" moves it to the redo branch, which
        // history_labels still includes: both occurrences still count.
        assert!(stack.undo());
        assert!(stack_contains_label(&stack, "trim"));
        assert_eq!(stack_label_count(&stack, "trim"), 2);
    }

    #[test]
    fn jump_to_history_index_back_forth_applies_effects_and_bounds() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        stack.execute(move_c1(&clips, 0.0, 10.0));
        stack.execute(move_c1(&clips, 10.0, 20.0));
        stack.execute(move_c1(&clips, 20.0, 30.0));
        assert_eq!(start_of(&clips, "c1"), 30.0);

        // Jumping to the current entry (index 2 == undo_len - 1) is a
        // no-op.
        assert!(stack.jump_to_history_index(2));
        assert_eq!(start_of(&clips, "c1"), 30.0);
        assert_eq!((stack.undo_len(), stack.redo_len()), (3, 0));

        // Back to just after the first entry: two undos applied.
        assert!(stack.jump_to_history_index(0));
        assert_eq!(start_of(&clips, "c1"), 10.0);
        assert_eq!((stack.undo_len(), stack.redo_len()), (1, 2));

        // Forward again to the last entry: two redos applied.
        assert!(stack.jump_to_history_index(2));
        assert_eq!(start_of(&clips, "c1"), 30.0);
        assert_eq!((stack.undo_len(), stack.redo_len()), (3, 0));

        // One step back, then out-of-range jumps refuse untouched.
        assert!(stack.jump_to_history_index(1));
        assert_eq!(start_of(&clips, "c1"), 20.0);
        assert!(!stack.jump_to_history_index(3), "total is 3 entries (0..=2)");
        assert!(!stack.jump_to_history_index(usize::MAX));
        assert_eq!(start_of(&clips, "c1"), 20.0);
        assert_eq!((stack.undo_len(), stack.redo_len()), (2, 1));
    }

    #[test]
    fn jump_to_cursor_semantics_zero_current_and_out_of_range() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        stack.execute(move_c1(&clips, 0.0, 10.0));
        stack.execute(move_c1(&clips, 10.0, 20.0));
        stack.execute(move_c1(&clips, 20.0, 30.0));

        // target == undo_len: the current position, a no-op true.
        assert!(stack.jump_to(3));
        assert_eq!(start_of(&clips, "c1"), 30.0);

        // Cursor 0: undo everything (the initial state, which has no
        // history entry).
        assert!(stack.jump_to(0));
        assert_eq!(start_of(&clips, "c1"), 0.0);
        assert_eq!((stack.undo_len(), stack.redo_len()), (0, 3));
        assert!(stack.jump_to(0), "already at cursor 0: still a no-op true");
        assert_eq!(start_of(&clips, "c1"), 0.0);

        // Forward two, then out-of-range targets refuse untouched.
        assert!(stack.jump_to(2));
        assert_eq!(start_of(&clips, "c1"), 20.0);
        assert!(!stack.jump_to(4), "combined total is 3 applied entries max");
        assert!(!stack.jump_to(usize::MAX));
        assert_eq!(start_of(&clips, "c1"), 20.0);
        assert_eq!((stack.undo_len(), stack.redo_len()), (2, 1));

        // Jump to the very end re-applies the whole redoable future.
        assert!(stack.jump_to(3));
        assert_eq!(start_of(&clips, "c1"), 30.0);
        assert!(!stack.can_redo());
    }

    // --- Named versions: HistoryVersion / take_version / restore_version --

    #[test]
    fn take_version_trims_name_stores_timestamp_verbatim_and_clones() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        let live_at_take = clips.borrow().clone();

        let version = stack
            .take_version("  Rough cut  ", &live_at_take, 1_700_000_123)
            .unwrap();
        assert_eq!(
            version.name, "Rough cut",
            "surrounding whitespace is trimmed"
        );
        assert_eq!(
            version.created_unix_secs, 1_700_000_123,
            "timestamp stored verbatim"
        );
        assert_eq!(
            version.clips,
            vec![Clip::new("c1", 0.0), Clip::new("c2", 100.0)],
            "whole list cloned at take time"
        );
        // Pure: taking recorded nothing.
        assert_eq!(stack.undo_len(), 0);
        assert!(!stack.can_undo() && !stack.can_redo());

        // Verbatim also means no validation: negative timestamps pass through.
        let epoch = stack.take_version("epoch", &live_at_take, -42).unwrap();
        assert_eq!(epoch.created_unix_secs, -42);

        // Later mutation of the source cannot leak into the taken version.
        stack.execute(move_c1(&clips, 0.0, 10.0));
        assert_eq!(start_of(&clips, "c1"), 10.0);
        assert_eq!(
            version.clips[0].start, 0.0,
            "version is a clone, not a view of the live list"
        );

        // Taking is pure even with a pending redo branch: it neither
        // records nor clears anything.
        assert!(stack.undo());
        assert_eq!(stack.redo_len(), 1);
        let live_undone = clips.borrow().clone();
        let while_undone = stack.take_version("while undone", &live_undone, 5).unwrap();
        assert_eq!(while_undone.created_unix_secs, 5);
        assert_eq!(stack.redo_len(), 1, "a take must not clear the redo branch");
        assert!(stack.redo());
        assert_eq!(start_of(&clips, "c1"), 10.0);
    }

    #[test]
    fn take_version_empty_name_is_err_and_empty_list_is_ok() {
        let stack = CommandStack::new();
        assert_eq!(
            stack.take_version::<Clip>("", &[], 100),
            Err("version name must not be empty".to_string())
        );
        assert_eq!(
            stack.take_version::<Clip>("  \t\n ", &[], 100),
            Err("version name must not be empty".to_string())
        );
        assert_eq!(stack.undo_len(), 0, "failed takes record nothing");

        // An empty clip list under a valid name is a valid version.
        let empty = stack.take_version::<Clip>("blank", &[], 100).unwrap();
        assert_eq!(empty.name, "blank");
        assert_eq!(empty.created_unix_secs, 100);
        assert!(empty.clips.is_empty());
    }

    #[test]
    fn restore_version_roundtrip_undo_returns_pre_restore_and_clears_redo() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        stack.execute(move_c1(&clips, 0.0, 10.0));

        let live_at_take = clips.borrow().clone();
        let version = stack
            .take_version("Rough cut", &live_at_take, 1_700_000_000)
            .unwrap();
        assert_eq!(version.created_unix_secs, 1_700_000_000);

        // Diverge from the version, then open a redo branch.
        stack.execute(move_c1(&clips, 10.0, 20.0));
        stack.execute(move_c1(&clips, 20.0, 30.0));
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 20.0);
        assert_eq!(stack.redo_len(), 1);
        let pre_restore = clips.borrow().clone();
        let undo_len_before = stack.undo_len();

        assert!(stack.restore_version(&version, &clips));
        assert_eq!(
            *clips.borrow(),
            version.clips,
            "restore applies the version whole"
        );
        assert_eq!(start_of(&clips, "c1"), 10.0);
        assert_eq!(
            stack.undo_len(),
            undo_len_before + 1,
            "restore is one history entry"
        );
        assert_eq!(stack.peek_undo_label(), Some("Restore version Rough cut"));
        assert!(
            !stack.can_redo(),
            "restore goes through execute: redo branch cleared"
        );
        assert_eq!(stack.redo_len(), 0);

        // Undoing the restore returns to the exact pre-restore list...
        assert!(stack.undo());
        assert_eq!(*clips.borrow(), pre_restore);
        assert_eq!(stack.peek_redo_label(), Some("Restore version Rough cut"));

        // ...and redoing it re-applies the version; the stored version
        // itself is never mutated by restore/undo/redo.
        assert!(stack.redo());
        assert_eq!(*clips.borrow(), version.clips);
        assert_eq!(version.clips, live_at_take);
    }

    #[test]
    fn restore_version_replaces_length_wholesale_and_undo_restores() {
        let target: SharedClips<i32> = Rc::new(RefCell::new(vec![1, 2, 3]));
        let mut stack = CommandStack::new();
        let version = stack.take_version("short", &[1], 99).unwrap();
        assert_eq!(version.created_unix_secs, 99);

        assert!(stack.restore_version(&version, &target));
        assert_eq!(*target.borrow(), [1], "length shrinks wholesale");
        assert_eq!(stack.peek_undo_label(), Some("Restore version short"));

        assert!(stack.undo());
        assert_eq!(
            *target.borrow(),
            [1, 2, 3],
            "undo of restore brings the dropped clips back"
        );
        assert!(stack.redo());
        assert_eq!(*target.borrow(), [1]);
    }

    #[test]
    fn restore_version_layers_over_recording_and_move_history() {
        let clips = demo_clips();
        let log = new_log();
        let mut stack = CommandStack::new();

        stack.execute(recording("before-version", &log));
        let live_at_take = clips.borrow().clone();
        let version = stack.take_version("V1", &live_at_take, 7).unwrap();

        stack.execute(move_c1(&clips, 0.0, 10.0));
        assert!(stack.restore_version(&version, &clips));
        assert_eq!(start_of(&clips, "c1"), 0.0, "restored to the version");

        // Undo walks back layer by layer: restore, then the move, then
        // the recording command below the version.
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 10.0, "undo of restore = pre-restore");
        assert!(stack.undo());
        assert_eq!(start_of(&clips, "c1"), 0.0, "undo of the move");
        assert!(stack.undo());
        assert_eq!(
            entries(&log),
            ["redo:before-version", "undo:before-version"]
        );
        assert!(!stack.can_undo());
    }

    // --- NamedVersions storage container (T1999, on T1708) ----------------

    #[test]
    fn named_versions_take_list_get_defaults_and_failed_take() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        let mut versions: NamedVersions<Clip> = NamedVersions::new();

        // Empty container: new() and Default agree, everything is OOB.
        assert!(versions.is_empty());
        assert_eq!(versions.len(), 0);
        assert!(versions.list_names().is_empty());
        assert!(versions.get(0).is_none());
        let defaulted: NamedVersions<Clip> = NamedVersions::default();
        assert!(defaulted.is_empty());
        assert_eq!(defaulted.len(), 0);
        assert!(defaulted.get(0).is_none());

        // Take delegates to stack.take_version: trimmed name, verbatim
        // timestamp, cloned clips, returned index addresses get().
        let live = clips.borrow().clone();
        assert_eq!(
            versions.take(&stack, "  Rough cut  ", &live, 1_700_000_000),
            Ok(0)
        );
        assert_eq!(versions.len(), 1);
        assert!(!versions.is_empty());
        assert_eq!(versions.list_names(), ["Rough cut"]);
        let first = versions.get(0).expect("index 0 was just taken");
        assert_eq!(first.name, "Rough cut", "name stored trimmed");
        assert_eq!(first.created_unix_secs, 1_700_000_000);
        assert_eq!(
            first.clips,
            vec![Clip::new("c1", 0.0), Clip::new("c2", 100.0)]
        );
        assert!(versions.get(1).is_none(), "index == len is OOB");

        // A second take appends after the first; later edits to the
        // live list never leak into either stored version.
        stack.execute(move_c1(&clips, 0.0, 10.0));
        let live_after_move = clips.borrow().clone();
        assert_eq!(
            versions.take(&stack, "After move", &live_after_move, 42),
            Ok(1)
        );
        assert_eq!(versions.list_names(), ["Rough cut", "After move"]);
        assert_eq!(versions.get(0).unwrap().clips[0].start, 0.0);
        assert_eq!(versions.get(1).unwrap().created_unix_secs, 42);
        assert_eq!(versions.get(1).unwrap().clips, live_after_move);
        // Taking recorded nothing: the only history entry is the move.
        assert_eq!((stack.undo_len(), stack.redo_len()), (1, 0));

        // Failed take (empty-after-trim name) propagates take_version's
        // Err verbatim and stores nothing.
        assert_eq!(
            versions.take(&stack, "  \t\n ", &live_after_move, 7),
            Err("version name must not be empty".to_string())
        );
        assert_eq!(versions.len(), 2);
        assert_eq!(versions.list_names(), ["Rough cut", "After move"]);
    }

    #[test]
    fn named_versions_restore_roundtrip_via_stack_and_mirror() {
        // `clips` is the undo mirror; `live` is the plain-Vec live list
        // the app copies the mirror back into after restore/undo/redo
        // (the mirror pattern in `restore_version`'s docs).
        let clips = demo_clips();
        let mut live = clips.borrow().clone();
        let initial = live.clone();
        let mut stack = CommandStack::new();
        let mut versions: NamedVersions<Clip> = NamedVersions::new();

        let index = versions
            .take(&stack, "Rough cut", &live, 1_700_000_000)
            .unwrap();
        assert_eq!(index, 0);

        // Diverge live + mirror from the version via a recorded move.
        stack.execute(move_c1(&clips, 0.0, 20.0));
        live = clips.borrow().clone();
        assert_eq!(live[0].start, 20.0);
        let pre_restore = live.clone();
        let undo_len_before = stack.undo_len();

        // Restore by index through the stack into the mirror, then
        // mirror -> live copy-back.
        assert!(versions.restore(&mut stack, index, &clips));
        assert_eq!(
            stack.peek_undo_label(),
            Some("Restore version Rough cut")
        );
        assert_eq!(
            stack.undo_len(),
            undo_len_before + 1,
            "restore is one history entry"
        );
        live = clips.borrow().clone();
        assert_eq!(
            live,
            vec![Clip::new("c1", 0.0), Clip::new("c2", 100.0)],
            "restore applies the stored version whole"
        );

        // Undoing the restore returns stack + mirror to the exact
        // pre-restore list; redoing re-applies the version.
        assert!(stack.undo());
        live = clips.borrow().clone();
        assert_eq!(live, pre_restore);
        assert_eq!(
            stack.peek_redo_label(),
            Some("Restore version Rough cut")
        );
        assert!(stack.redo());
        live = clips.borrow().clone();
        assert_eq!(live[0].start, 0.0);

        // Restore never mutates the stored version.
        let stored = versions.get(index).unwrap();
        assert_eq!(stored.name, "Rough cut");
        assert_eq!(stored.created_unix_secs, 1_700_000_000);
        assert_eq!(stored.clips, initial);
    }

    #[test]
    fn named_versions_remove_shifts_and_oob_paths_leave_everything_untouched() {
        let clips = demo_clips();
        let mut stack = CommandStack::new();
        let mut versions: NamedVersions<Clip> = NamedVersions::new();

        let live = clips.borrow().clone();
        assert_eq!(versions.take(&stack, "A", &live, 1).unwrap(), 0);
        stack.execute(move_c1(&clips, 0.0, 10.0));
        let live_after_move = clips.borrow().clone();
        assert_eq!(
            versions.take(&stack, "B", &live_after_move, 2).unwrap(),
            1
        );
        assert_eq!(versions.list_names(), ["A", "B"]);

        // OOB restore: false, and neither mirror nor history is
        // touched — not even a pending redo branch (no entry recorded,
        // redo not cleared by a delegated execute).
        assert!(stack.undo()); // open a redo branch; c1 back to 0.0
        assert_eq!((stack.undo_len(), stack.redo_len()), (0, 1));
        let mirror_before = clips.borrow().clone();
        assert!(!versions.restore(&mut stack, 2, &clips), "index == len");
        assert!(!versions.restore(&mut stack, usize::MAX, &clips));
        assert_eq!(*clips.borrow(), mirror_before);
        assert_eq!(
            (stack.undo_len(), stack.redo_len()),
            (0, 1),
            "failed restore records nothing and keeps the redo branch"
        );
        assert!(stack.redo(), "redo branch survived the failed restores");
        assert_eq!(start_of(&clips, "c1"), 10.0);

        // OOB remove: false, storage untouched.
        assert!(!versions.remove(2));
        assert!(!versions.remove(usize::MAX));
        assert_eq!(versions.len(), 2);
        assert_eq!(versions.list_names(), ["A", "B"]);

        // In-range remove: true, later versions shift down by one and
        // stay addressable by their new index.
        assert!(versions.remove(0));
        assert_eq!(versions.len(), 1);
        assert_eq!(versions.list_names(), ["B"]);
        let shifted = versions.get(0).unwrap();
        assert_eq!(shifted.name, "B");
        assert_eq!(shifted.created_unix_secs, 2);
        assert_eq!(shifted.clips, live_after_move);
        assert!(versions.get(1).is_none());

        // Removing the last version empties the container; further
        // remove/restore are plain OOB false.
        assert!(versions.remove(0));
        assert!(versions.is_empty());
        assert_eq!(versions.len(), 0);
        assert!(versions.list_names().is_empty());
        assert!(!versions.remove(0));
        let mirror_before = clips.borrow().clone();
        let undo_len_before = stack.undo_len();
        assert!(!versions.restore(&mut stack, 0, &clips));
        assert_eq!(*clips.borrow(), mirror_before);
        assert_eq!(stack.undo_len(), undo_len_before);
    }

    // --- NamedVersions persistence (T2075) ---------------------------------
    //
    // `demo_clips()` / `Clip` are test-local and not serializable, so
    // the generic persistence is exercised with `String` / `i32`
    // clips instead. `TimelineClip` persistence itself is blocked on
    // the timeline derive wave (`TimelineClip` in `timeline.rs`
    // derives neither `Serialize` nor `Deserialize` yet); the
    // compile-only test below pins the storage-side usage.

    fn named_versions_temp_path(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "openreel_named_versions_{}_{}_{}.json",
            tag,
            std::process::id(),
            nanos
        ))
    }

    #[test]
    fn named_versions_json_roundtrip_preserves_versions() {
        let stack = CommandStack::new();
        let mut versions: NamedVersions<String> = NamedVersions::new();
        versions
            .take(
                &stack,
                "Rough cut",
                &vec!["a".to_string(), "b".to_string()],
                1_700_000_000,
            )
            .unwrap();
        versions
            .take(&stack, "Empty", &Vec::<String>::new(), 42)
            .unwrap();

        let json = versions.to_json().unwrap();
        assert!(json.contains("\"versions\""), "shape: {json}");
        assert!(json.contains("\"Rough cut\""), "shape: {json}");
        assert!(
            json.contains("\"created_unix_secs\": 1700000000"),
            "shape: {json}"
        );

        let loaded = NamedVersions::<String>::from_json(&json).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded.list_names(), ["Rough cut", "Empty"]);
        let first = loaded.get(0).unwrap();
        assert_eq!(first.created_unix_secs, 1_700_000_000);
        assert_eq!(first.clips, vec!["a".to_string(), "b".to_string()]);
        let second = loaded.get(1).unwrap();
        assert_eq!(second.created_unix_secs, 42);
        assert!(second.clips.is_empty());

        // The generic core is clip-type agnostic: `i32` clips too.
        let mut ints: NamedVersions<i32> = NamedVersions::new();
        ints.take(&stack, "Ints", &vec![1, 2, 3], 7).unwrap();
        let ints_loaded =
            NamedVersions::<i32>::from_json(&ints.to_json().unwrap()).unwrap();
        assert_eq!(ints_loaded.get(0).unwrap().clips, vec![1, 2, 3]);

        // Empty container round-trips as an empty versions list.
        let empty: NamedVersions<String> = NamedVersions::new();
        let empty_loaded =
            NamedVersions::<String>::from_json(&empty.to_json().unwrap()).unwrap();
        assert!(empty_loaded.is_empty());

        // Malformed JSON and wrong-shape JSON are errors, not panics.
        assert!(NamedVersions::<String>::from_json("{not json").is_err());
        assert!(NamedVersions::<String>::from_json("{}").is_err());
        assert!(NamedVersions::<String>::from_json("[]").is_err());
    }

    #[test]
    fn named_versions_save_load_temp_file_roundtrip_and_overwrite() {
        let path = named_versions_temp_path("roundtrip");
        let _ = std::fs::remove_file(&path);
        let stack = CommandStack::new();
        let mut versions: NamedVersions<String> = NamedVersions::new();
        versions
            .take(&stack, "A", &vec!["x".to_string()], 1)
            .unwrap();
        versions
            .take(&stack, "B", &vec!["y".to_string(), "z".to_string()], 2)
            .unwrap();

        versions.save_to_path(&path).unwrap();
        assert!(path.exists(), "saved file exists at {}", path.display());
        assert!(
            !path.with_extension("json.tmp").exists(),
            "atomic temp file was renamed away"
        );
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(on_disk.contains("\"versions\""), "shape: {on_disk}");

        let loaded = NamedVersions::<String>::load_from_path(&path).unwrap();
        assert_eq!(loaded.list_names(), ["A", "B"]);
        assert_eq!(loaded.get(1).unwrap().created_unix_secs, 2);
        assert_eq!(
            loaded.get(1).unwrap().clips,
            vec!["y".to_string(), "z".to_string()]
        );

        // Saving again renames over the existing destination (the
        // Windows retry path) and the new contents win.
        assert!(versions.remove(0));
        versions.save_to_path(&path).unwrap();
        let reloaded = NamedVersions::<String>::load_from_path(&path).unwrap();
        assert_eq!(reloaded.list_names(), ["B"]);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn named_versions_load_missing_is_empty_and_malformed_names_path() {
        // Missing file: documented Ok(empty), no existence check needed.
        let missing = named_versions_temp_path("missing");
        let _ = std::fs::remove_file(&missing);
        let loaded = NamedVersions::<String>::load_from_path(&missing).unwrap();
        assert!(loaded.is_empty());
        assert_eq!(loaded.len(), 0);

        // Malformed file: Err naming the path.
        let bad = named_versions_temp_path("malformed");
        std::fs::write(&bad, "{not json").unwrap();
        let err = NamedVersions::<String>::load_from_path(&bad).unwrap_err();
        assert!(
            err.contains(&bad.display().to_string()),
            "error names path: {err}"
        );
        let _ = std::fs::remove_file(&bad);

        // Well-formed JSON of the wrong shape is likewise an Err
        // naming the path (not a silent empty container).
        let wrong_shape = named_versions_temp_path("wrong_shape");
        std::fs::write(&wrong_shape, "{}").unwrap();
        let err = NamedVersions::<String>::load_from_path(&wrong_shape).unwrap_err();
        assert!(
            err.contains(&wrong_shape.display().to_string()),
            "error names path: {err}"
        );
        let _ = std::fs::remove_file(&wrong_shape);
    }

    #[test]
    fn named_versions_timeline_clip_compile_only_usage() {
        // Compile-only pin for the intended app clip type:
        // `NamedVersions<TimelineClip>` storage (take/get) works, but
        // persistence (`to_json`/`save_to_path`) is blocked until
        // `TimelineClip` derives `Serialize`/`Deserialize` in
        // `timeline.rs` (derive wave; not this module's file), so no
        // serde call is made here.
        let clip = crate::timeline::TimelineClip::new(
            0,
            0.0,
            4.0,
            "Intro",
            egui::Color32::from_rgb(80, 140, 220),
        );
        let stack = CommandStack::new();
        let mut versions: NamedVersions<crate::timeline::TimelineClip> =
            NamedVersions::new();
        let index = versions
            .take(&stack, "Rough cut", &[clip], 1_700_000_000)
            .unwrap();
        assert_eq!(index, 0);
        assert_eq!(versions.len(), 1);
        let stored = versions.get(0).unwrap();
        assert_eq!(stored.name, "Rough cut");
        assert_eq!(stored.created_unix_secs, 1_700_000_000);
        assert_eq!(stored.clips.len(), 1);
        assert_eq!(stored.clips[0].label.as_str(), "Intro");
    }
}
