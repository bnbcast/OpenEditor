//! Parallel segment-export SESSION store — Rust backend for the Tauri
//! shim's `window.openreel.exportSegments` surface.
//!
//! Tauri port of the session half of Electron
//! `apps/desktop/src/main/ipc/segment-export.ts` (the `live` map, worker
//! init/next/audio-chunk/audio-finish/fail/cancel) plus the take-next
//! cursor of `SegmentSession` (`apps/desktop/src/main/sidecar/
//! segment-session.ts`). Rendering/encoding are NOT here: video segments
//! are encoded through the frame pipe / `export_*` transport (T15
//! `segment_spawn`). The final join IS here (`export_segments_join`,
//! T76): this module implements a minimal std-ffmpeg concat join
//! locally (audio-aware, unlike a video-only `-map 0:v:0` pass). A
//! successful join settles the session, destroys its worker windows
//! and removes the scratch dir (see Semantics).
//!
//! ## Shim alignment (verified against `apps/web/src/desktop/tauri-bridge.ts`)
//!
//! ```text
//! bridge method                                   invoke command                args (JS keys)                              -> result
//! exportSegments.start(args)                      export_segments_start         flat args object (below)                    { sessionId, jobId, encoder, totalFrames, frameRate, workers, segmentDir, audioWavPath }
//! exportSegments.init(sessionId)                  export_segments_init          { sessionId }                               { sessionId, jobId, settings, totalFrames, frameRate, segmentDir, audioWavPath, prores }
//! exportSegments.next(sessionId)                  export_segments_next          { sessionId }                               { index, startFrame, endFrame } | null
//! (no bridge method yet)                          export_segments_complete_segment { sessionId, index }                    { sessionId, index, completed, total, framesDone, totalFrames, phase } (emits a "progress" event, see below)
//! exportSegments.writeAudioChunk(id, chunk, pos)  export_segments_audio_chunk   { sessionId, chunk, position }              void
//! exportSegments.finishAudio(sessionId)           export_segments_audio_finish  { sessionId }                               { sessionId, jobId, path, audioWavPath }
//! exportSegments.fail(sessionId, message)         export_segments_fail          { sessionId, message }                      void (emits an "error" event, see below)
//! exportSegments.cancel(sessionId)                export_segments_cancel        { sessionId }                               void
//! exportSegments.join(sessionId, outputPath)      export_segments_join          { sessionId, outputPath }                   { sessionId, jobId, outputPath, output, path, inputCount, hasAudio, code, stderrTail } (emits a "done" event on success)
//! exportSegments.onEvent(cb)                      (event, no command)           -                                           listens on "openreel:exportSegments:event"
//! ```
//!
//! The canonical id is the **sessionId** (Electron's `sessionId`, a UUID
//! generated here at start), NOT the queue jobId: the jobId is carried
//! inside the session and handed back by `init` so workers can load the
//! project snapshot (`apps/web/src/services/export-queue/segment-worker.ts`
//! awaits `init(sessionId)` then `loadSnapshot(init.jobId)`). For direct /
//! draft callers that use the jobId-shaped draft contract, `jobId` is
//! accepted as an alias for `sessionId` on every command except `start`
//! (where `jobId` keeps its Electron meaning: the queue job), and
//! `bytes`/`data` alias `chunk`, `error` aliases `message`.
//!
//! `start` takes the shim's flat payload from
//! `parallel-segment-export.ts` — `{ jobId, settings, start, segments,
//! workers }` — where `settings` is the `VideoExportSettings` the workers
//! render with and `start` is the `nativeStartFields(...)` export-start
//! object (`{ frameRate, totalFrames, outputPath, codec, ... }`). The
//! Electron return `{ sessionId, encoder }` is preserved (plus extra
//! fields the JS callers ignore). `audio_finish` returns `{ path, ... }`
//! per the draft contract; the Electron/`global.d.ts` type is `void`, and
//! the worker (`SegmentAudioBackend.closeAudio`) ignores the value, so
//! returning the path is compatible and lets a future Rust join find the
//! WAV without a second lookup.
//!
//! ## Registration (integrator, single handler in `src/lib.rs`)
//!
//! ```text
//! // src/commands/mod.rs
//! pub mod export_segments;
//! // src/lib.rs builder
//! .manage(commands::export_segments::ExportSegmentsState::default())
//! // src/lib.rs generate_handler![...]
//! commands::export_segments::export_segments_start,
//! commands::export_segments::export_segments_init,
//! commands::export_segments::export_segments_next,
//! commands::export_segments::export_segments_complete_segment,
//! commands::export_segments::export_segments_audio_chunk,
//! commands::export_segments::export_segments_audio_finish,
//! commands::export_segments::export_segments_fail,
//! commands::export_segments::export_segments_cancel,
//! commands::export_segments::export_segments_join,
//! ```
//!
//! INTEGRATOR NOTE (verified T155; `complete_segment` added T251): this block has landed — `lib.rs`
//! manages `ExportSegmentsState` and registers all nine commands
//! including `export_segments_join` and (T251) `export_segments_complete_segment`, and the tauri-bridge shim exposes
//! `exportSegments.join(sessionIdOrArgs, outputPath?)` ->
//! `invokeOrUnavailable("export_segments_join", { sessionId, outputPath })`.
//! (The shim comment above its `join` still says no command exists yet;
//! stale comment only — the invoke itself is live.) No further
//! registration is needed; dedupe if a later merge re-adds the line.
//! T315 adds no command: progress rides the existing
//! `export_segments_complete_segment` / `export_segments_audio_finish`
//! invokes (the latter only gains a Tauri-injected `AppHandle`
//! parameter, invisible to JS callers).
//!
//! ## Semantics ported from Electron
//!
//! - Store: one session per `sessionId` (`start` mints a UUID, mirroring
//!   `randomUUID()`), settings snapshot stored verbatim for `init` to hand
//!   to every worker, scratch dir `app_data_dir()/segment-sessions/<id>/`
//!   (Electron: an `mkdtemp` scratch dir + a separate audio temp path;
//!   here the WAV is `<dir>/audio.wav` so teardown is one `rm`).
//! - `next`: hands segments out in timeline order, one cursor shared by
//!   all video workers (`SegmentSession.take`); `null` when exhausted,
//!   cancelled or unknown — the worker loop treats falsy as "done".
//! - Segments: an explicit `segments` plan is validated to tile
//!   `[0, totalFrames)` exactly (Electron's `SegmentSession` constructor
//!   throws `"The segments do not tile the export: ..."` / `"The segments
//!   cover X of Y frames."` — same messages). Without one, tiling is
//!   derived by a simplified port of core `planSegments` /
//!   `decideSegments` (`packages/core/src/export/segment-plan.ts`):
//!   total from `start.totalFrames` / `settings.totalFrames`, else
//!   `ceil((rangeEnd - rangeStart) * fps)` from duration/range fields;
//!   target segment = `settings.targetSegmentFrames` / `segmentFrames`
//!   if given, else `round(6 * fps)` (`TARGET_SEGMENT_SECONDS = 6`, so
//!   180 frames at 30 fps — there is no 150-frame default in Electron);
//!   boundaries snap to `settings.cutFrames` within a third of the
//!   target, `settings.forbiddenSpans` are honoured. No project is
//!   available here, so clip-derived cuts/history spans (Electron
//!   `segmentInputsFor`) are NOT computed — only explicit
//!   settings/start fields. Also not applied: Electron's `>= 2 segments`
//!   and `MIN_PARALLEL_SECONDS` gates (this store accepts a 1-segment
//!   plan; the real caller, `planParallelExport`, already guarantees
//!   `decideSegments` passed).
//! - Audio: positioned writes into the WAV (`writeAudioChunk` carries an
//!   explicit `position` in the shim; Electron writes at `position` into
//!   a lazily opened `"w+"` handle). The audio worker
//!   (`SegmentAudioBackend`) writes a placeholder WAV header at offset 0,
//!   PCM after it, then rewrites the header with real lengths at offset
//!   0 before finishing. `audio_finish` therefore finalizes adaptively:
//!   if the file already starts with a RIFF/WAVE header (the shim flow)
//!   it patches the two size fields in place from the actual file length;
//!   if callers appended raw PCM (the draft append contract) it PREPENDS
//!   a header built with the `buildWavHeader` format
//!   (`native-ffmpeg-backend.ts`: 44-byte PCM16 header — channels and
//!   sample rate from `settings.audioSettings` / `start.audio*`, defaults
//!   2ch/48kHz) by streaming the raw file behind the new header. It never
//!   prepends a second header in front of a worker-written one.
//! - Completion (`export_segments_complete_segment`, T251; frame
//!   progress T315): a finished worker reports its segment `index`;
//!   the index is recorded in `Session.completed` (validated against
//!   the plan when one exists) and a `{ sessionId, type: "progress",
//!   completed, total, framesDone, totalFrames, phase }` event is
//!   emitted on `openreel:exportSegments:event` (`total` = planned
//!   segment count, 0 for a plan-less session; `framesDone` = summed
//!   `endFrame - startFrame` of the completed segments,
//!   `totalFrames` = summed planned ranges, == the session total for
//!   a tiled plan). `phase` follows Electron `maybeAssemble`:
//!   `"Rendering segments"` while incomplete, `"Rendering audio"`
//!   once every segment is complete but the WAV is not finished (the
//!   editor must not join yet), and `"Joining segments"` once both
//!   are done. `audio_finish` emits that last progress on its first
//!   finish when the segments already all completed — together these
//!   are exactly the events the editor's `parallel-segment-export.ts`
//!   progress branch consumes (`framesDone`/`totalFrames` share +
//!   the Tauri join trigger on a non-`"Rendering audio"` all-frames
//!   progress). Join still verifies completeness itself (T251/T76):
//!   `incomplete_segments_error` is both the `allComplete` predicate
//!   behind the phase choice and the join gate.
//! - Join (`export_segments_join`, T76): snapshots the session under the
//!   lock (rejecting a concurrent join via `Session.joining`; for a
//!   session with a segment plan, also rejecting unless `completed`
//!   holds every planned index — `not all segments complete: X/Y`,
//!   checked before `joining` is set so the caller can finish the rest
//!   and retry; plan-less dir-scan sessions skip this gate), resolves
//!   the output from the `outputPath` arg falling back to
//!   `start.outputPath`, requires every planned segment file
//!   (`Session::segment_path`, sorted by index; a dir scan of
//!   `segment-*.ts|.mov` is the fallback for a plan-less session) and
//!   rejects an output inside the session dir, refuses an
//!   expected-but-unfinished WAV instead of force-finalizing it
//!   (T447 #3; audio never written still finalizes header-only for
//!   the video-only fallback), then spawns std ffmpeg:
//!   `-y -f concat -safe 0 -i <dir>/concat.txt -i <dir>/audio.wav
//!   [-f ffmetadata -i <dir>/chapters.ffmeta] -map 0:v:0 -map 1:a:0
//!   -c:v copy [-tag:v hvc1] -c:a aac [-b:a Nk] [-map_chapters I]
//!   -video_track_timescale N -movflags +faststart -progress pipe:2 <output>`
//!   (T448 Electron `buildAssembleArgs` parity: the WAV is re-encoded —
//!   AAC clamped 32..512k, `pcm_s24le` for ProRes — never stream-copied;
//!   HEVC video gets the `hvc1` tag; the track timescale is pinned to the
//!   frame grid; validated `start.chaptersMetadata` is muxed as chapters.
//!   The concat list holds the segment files sorted, single quotes escaped
//!   Electron-style; the audio input/map is included only when `audio.wav`
//!   exists with data — a video-only fallback for draft callers that never
//!   ran an audio worker; the chapters input takes the next index). The
//!   child is polled (`try_wait`, 50 ms) and killed when the session
//!   disappears (cancel/fail teardown). On success it emits
//!   `{ sessionId, type: "done", encoder, workers, outputPath }`
//!   (Electron `maybeAssemble`'s done event), then settles the session
//!   (`settled`, NOT `cancelled`), destroys its worker windows and
//!   removes the scratch dir. On failure it returns `Err`, clears
//!   `joining` and leaves the session live for retry/`fail`/`cancel`.
//! - `fail`: emits `{ sessionId, type: "error", message }` on
//!   `openreel:exportSegments:event` (so the editor's
//!   `parallel-segment-export` loop throws), then marks the session
//!   cancelled/settled, destroys its worker windows and removes the
//!   scratch dir. `cancel`: same teardown without the event (Electron's
//!   cancel is silent; the canceller already knows). Both are idempotent
//!   no-ops for unknown/settled sessions, like Electron's `fail()` /
//!   `cancelSegmentExport()`. Worker windows use the T18/T53 labels
//!   (`windows_aux::segment_worker_label`: `segment-<sessionId>-<idx>` per
//!   video worker — `idx` omitted defaults to 0 — `segment-<sessionId>-audio`
//!   audio, plus the legacy plain `segment-<sessionId>` video label)
//!   destroyed via `windows_aux::aux_destroy_segment_session_windows`,
//!   scoped to this session's `segment-<sessionId>-*` labels at any index
//!   (NOT the global `aux_destroy_all_windows`, which would also kill
//!   `linkedcomp-*` windows and other sessions' workers). `init` on a
//!   missing session throws Electron's exact
//!   `"This parallel export is no longer running."`;
//!   `next` on one returns `null`; audio commands throw the same message.
//!
//! ## Deliberate gaps (not silently degraded)
//!
//! - Worker windows ARE opened at `start` (T102, mirroring Electron):
//!   after the session is stored, `min(workers, segments)` hidden video
//!   windows (per-worker labels `segment-<sessionId>-<idx>`, T53, one
//!   `windows_aux::segment_worker_open` call per index, all with the same
//!   session/role hash) plus 1 audio window. Best-effort per window:
//!   failures are logged and collected, and `start` only fails (tearing
//!   the just-created session down) when EVERY window fails — Electron
//!   fails `start` when window creation throws.
//! - No encoder probing / `resolveExportArgs`: `encoder` in the start
//!   result is an explicit `start.encoder` if supplied, else the
//!   software fallback for the codec (`libx264`/`libx265`/`prores_ks`/…,
//!   Electron's `SOFTWARE_FALLBACK`) — unverified against the installed
//!   ffmpeg, and the hardware-encoder worker cap is not applied. It is
//!   only used by callers as a display fallback for the done event.
//! - Segment completion is caller-reported (T251), not verified here:
//!   `export_segments_complete_segment` records finished indices and
//!   emits `progress` (T315 `framesDone`/`totalFrames`/`phase`, at
//!   segment completions and at the audio-finish join-ready point),
//!   and the join gates on it, but Rust still does not check
//!   per-segment frame counts (`SegmentSession.complete` exactness —
//!   the Tauri segment backend verifies the count locally before
//!   reporting) and has no per-frame `reportProgress` command, so
//!   progress does not move during a segment the way Electron's
//!   throttled per-frame updates do. T448 adds Electron
//!   `buildAssembleArgs`'s join extras that apply here (chapters, `hvc1`
//!   tag, `-video_track_timescale`, clamped AAC bitrate, AAC/`pcm_s24le`
//!   audio encode instead of the former `-c:a copy` of the PCM WAV) but
//!   NOT its other assemble inputs (Dolby/smart-audio copy, caption
//!   inputs, start timecode — all blocked for parallel segments upstream),
//!   and non-ProRes segments still go through the concat demuxer instead
//!   of Electron's byte-append of the timestamp-pinned `.ts` files
//!   (`segment-session.ts assemble`; unverified whether the demuxer
//!   re-basing shows up as boundary drift — see the T448 report).
//! - `fail`/`cancel` kill in-flight segment ffmpeg children (T448):
//!   teardown now also cancels the session in `segments::SegmentState`
//!   (`segment_cancel`'s body) and kills the `TauriSegmentBackend` pipe
//!   jobs `tauri-segment-<sessionId>-<index>` in `export_pipe`, like
//!   Electron's `cancelSegmentJobs`; the join child is killed by its
//!   `session_is_live` poll. Scratch-dir removal remains best-effort and
//!   may lag a just-killed encoder releasing its segment file on Windows.
//! - Binary chunks must reach Rust as a Uint8Array / number array
//!   (`Vec<u8>`, the `fs_write_chunk` / `export_write_frame` convention).
//!   The shim passes the worker's `ArrayBuffer` through as-is, which a
//!   JSON-shaped invoke may mangle — the shim should convert
//!   `ArrayBuffer -> Uint8Array` (as `renderCache.put` already does)
//!   before this transport carries real audio.

use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};

/// Event the editor subscribes to (`exportSegments.onEvent` in the shim,
/// Electron `CHANNELS.exportSegmentsEvent`).
const EXPORT_SEGMENTS_EVENT: &str = "openreel:exportSegments:event";
/// Electron's exact error for worker pulls against a dead session
/// (`segmentWorkerInit` / `segmentAudioChunk` / `segmentAudioFinish`).
const NOT_RUNNING_MESSAGE: &str = "This parallel export is no longer running.";
/// `segmentInputsFor` / `decideSegments` fps fallback when neither
/// `start.frameRate` nor `settings.frameRate` is present.
const DEFAULT_FRAME_RATE: f64 = 30.0;
/// Core `TARGET_SEGMENT_SECONDS`: wanted segment length in seconds.
const TARGET_SEGMENT_SECONDS: f64 = 6.0;
/// PCM16 WAV header size (`WAV_HEADER_BYTES` in native-ffmpeg-backend.ts).
const WAV_HEADER_BYTES: usize = 44;
/// Join stderr tail kept for error messages (Electron's
/// `(tail + text).slice(-4096)` in segment-session.ts).
const JOIN_STDERR_TAIL_BYTES: usize = 4096;

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// One segment handed out by `export_segments_next` (Electron
/// `SessionSegment` / core `ExportSegment`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSegment {
    pub index: u64,
    pub start_frame: u64,
    pub end_frame: u64,
}

/// A live (or being-torn-down) parallel-export session. Keyed in the
/// state map by session id; `job_id` is the queue job whose project
/// snapshot the workers load (Electron `args.jobId`).
// Several fields (`start_args`, `snapshot_ref`) are stored unread;
// `output_path` / `encoder` / `workers` are read by the join (T76).
#[allow(dead_code)]
pub struct Session {
    /// Queue job id from the start payload, when supplied.
    pub job_id: Option<String>,
    /// `VideoExportSettings` snapshot handed verbatim to every worker
    /// by `init` (Electron `entry.args.settings`).
    pub settings: Value,
    /// The `start` sub-object (`nativeStartFields(...)`), kept for the
    /// future join step (output path, codec, frame rate ...).
    pub start_args: Value,
    /// Optional caller-supplied project-snapshot reference (draft
    /// contract); stored, not interpreted (workers load the snapshot
    /// from IndexedDB by `job_id`).
    pub snapshot_ref: Option<Value>,
    /// Segments to hand out, in order (explicit plan or derived tiling).
    pub segments: Vec<ExportSegment>,
    /// Total export frames the segments tile (`session.totalFrames`).
    pub total_frames: u64,
    /// Export frame rate (`start.frameRate` falling back to settings).
    pub frame_rate: f64,
    /// Best-effort encoder name reported at start (see module gaps).
    pub encoder: String,
    /// Requested concurrent workers, Electron-clamped to 1..=8.
    pub workers: u32,
    /// Final output path from `start.outputPath`, when supplied.
    pub output_path: Option<String>,
    /// Whether the codec is ProRes (segment files are `.mov`, else `.ts`).
    pub prores: bool,
    /// Cursor into `segments` for `next` (`SegmentSession.nextIndex`).
    pub next_index: usize,
    /// Segment indices reported finished via
    /// `export_segments_complete_segment` (T251). The join requires
    /// this to hold every planned index when a plan exists.
    pub completed: BTreeSet<usize>,
    /// Scratch directory holding the audio WAV and (future) segments.
    pub segment_dir: PathBuf,
    /// `<segment_dir>/audio.wav`, written by the audio worker.
    pub audio_wav_path: PathBuf,
    /// Lazily opened WAV handle for positioned writes (Electron's
    /// `audio.handle`, opened `"w+"` on the first chunk).
    pub audio_writer: Option<File>,
    /// Highest byte offset reached in the WAV (append fallback cursor).
    pub audio_len: u64,
    /// Audio defaults for raw-PCM header synthesis at finish.
    pub audio_channels: u16,
    pub audio_sample_rate: u32,
    /// Set by `audio_finish` once the WAV is closed and finalized.
    pub audio_finished: bool,
    /// Terminal marks, set before the session is removed from the map
    /// (Electron `entry.settled` + `session.cancelled`).
    pub cancelled: bool,
    pub settled: bool,
    /// Set while `export_segments_join` runs ffmpeg: concurrent-join
    /// guard, cleared on join failure (success settles/removes instead).
    pub joining: bool,
    /// Failure message recorded by `fail` before teardown.
    pub error: Option<String>,
}

impl Session {
    /// Scratch file for one segment, Electron
    /// `SegmentSession.segmentPath`: `segment-0000.ts` (or `.mov` for
    /// ProRes) inside the session dir. Not created here — the segment
    /// encodes (T15 spawn/pipe) own their files.
    #[allow(dead_code)]
    pub fn segment_path(&self, index: u64) -> PathBuf {
        self.segment_dir.join(format!(
            "segment-{index:04}.{}",
            if self.prores { "mov" } else { "ts" }
        ))
    }
}

/// Managed state for the `export_segments_*` commands: live sessions
/// keyed by session id. Register with
/// `.manage(ExportSegmentsState::default())` in `crate::run`.
pub struct ExportSegmentsState {
    sessions: Mutex<HashMap<String, Session>>,
}

impl Default for ExportSegmentsState {
    fn default() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
        }
    }
}

/// Lock without panicking on a poisoned mutex (segments.rs pattern): a
/// panicked sibling command must not wedge every other session.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

// ---------------------------------------------------------------------------
// Result / event payloads
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSegmentsStartResult {
    pub session_id: String,
    /// Queue job id echoed from the start payload (`null` if absent).
    pub job_id: Option<String>,
    /// Best-effort encoder (see module gaps); Electron returns the
    /// probed/resolved encoder here.
    pub encoder: String,
    pub total_frames: u64,
    pub frame_rate: f64,
    pub workers: u32,
    pub segment_dir: String,
    pub audio_wav_path: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSegmentsInitResult {
    pub session_id: String,
    /// Queue job id the workers load their project snapshot by.
    pub job_id: Option<String>,
    pub settings: Value,
    pub total_frames: u64,
    pub frame_rate: f64,
    /// Session scratch dir (T81): the segment backend derives its segment
    /// file from it with `Session::segment_path` naming
    /// (`segment-0000.ts|.mov`), since `init` is the only session query a
    /// worker window can make for its own session.
    pub segment_dir: String,
    /// `<segment_dir>/audio.wav`, written by the audio worker.
    pub audio_wav_path: String,
    /// Whether segment files are `.mov` (ProRes) instead of `.ts`.
    pub prores: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSegmentsAudioFinishResult {
    pub session_id: String,
    pub job_id: Option<String>,
    /// Finalized WAV path (the draft contract's `{ path }`).
    pub path: String,
    /// Same path under the Electron-side name.
    pub audio_wav_path: String,
}

/// Payload of the `error` variant of
/// `openreel:exportSegments:event` (Electron `SegmentEvent::error`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportSegmentsErrorEvent {
    session_id: String,
    #[serde(rename = "type")]
    event_type: String,
    message: String,
}

/// Result of `export_segments_join` (T76). `output_path` is canonical;
/// `output`/`path` alias it for draft-contract callers (mirrors
/// `audio_finish` returning both path spellings).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSegmentsJoinResult {
    pub session_id: String,
    pub job_id: Option<String>,
    pub output_path: String,
    /// Alias of `output_path` (join-result `output` spelling).
    pub output: String,
    /// Alias of `output_path` (draft `{ path }` contract).
    pub path: String,
    /// Segment files fed to the concat demuxer.
    pub input_count: usize,
    /// Whether `audio.wav` was muxed as the second input.
    pub has_audio: bool,
    pub code: i32,
    pub stderr_tail: String,
}

/// Result of `export_segments_complete_segment` (T251): the segment
/// just marked, plus the running completion counts the `progress`
/// event carries (`completed` of `total` planned segments, and —
/// T315 — `framesDone` of `totalFrames` with the event `phase`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSegmentsCompleteSegmentResult {
    pub session_id: String,
    pub index: usize,
    pub completed: usize,
    pub total: usize,
    pub frames_done: u64,
    pub total_frames: u64,
    pub phase: String,
}

/// Payload of the `progress` variant of
/// `openreel:exportSegments:event` (T251 segment counts; T315 the
/// Electron `SegmentEvent::progress` frame fields the editor's
/// `parallel-segment-export.ts` consumes: `framesDone` /
/// `totalFrames` drive its progress share and its Tauri join trigger,
/// `phase` is Electron `maybeAssemble`'s phase name). Emitted by
/// `export_segments_complete_segment` and by
/// `export_segments_audio_finish` (the `Joining segments` case).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportSegmentsProgressEvent {
    session_id: String,
    #[serde(rename = "type")]
    event_type: String,
    completed: usize,
    total: usize,
    frames_done: u64,
    total_frames: u64,
    phase: String,
}

/// Payload of the `done` variant of `openreel:exportSegments:event`
/// (Electron `SegmentEvent::done`, emitted by `maybeAssemble`), plus
/// the joined `outputPath` for Tauri callers.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportSegmentsDoneEvent {
    session_id: String,
    #[serde(rename = "type")]
    event_type: String,
    encoder: String,
    workers: u32,
    output_path: String,
}

// ---------------------------------------------------------------------------
// Lenient JSON reads (segments.rs pattern: numbers or numeric strings)
// ---------------------------------------------------------------------------

fn json_f64(value: Option<&Value>) -> Option<f64> {
    let number = match value {
        Some(Value::Number(n)) => n.as_f64()?,
        Some(Value::String(s)) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if number.is_finite() {
        Some(number)
    } else {
        None
    }
}

fn first_f64(objs: &[&Value], keys: &[&str]) -> Option<f64> {
    for obj in objs {
        for key in keys {
            if let Some(number) = json_f64(obj.get(key)) {
                return Some(number);
            }
        }
    }
    None
}

fn json_string(obj: &Value, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Resolve the session id from the canonical `sessionId` or the draft
/// `jobId` alias. The value must be a session id minted by `start`.
fn resolve_session_id(
    command: &str,
    session_id: Option<String>,
    job_id: Option<String>,
) -> Result<String, String> {
    for id in [session_id, job_id].into_iter().flatten() {
        let trimmed = id.trim().to_string();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
    }
    Err(format!("{command}: sessionId is required"))
}

/// Planned segment indices as the `usize` set `Session.completed`
/// holds (plan indices are positional, so the cast cannot wrap).
fn planned_segment_indices(segments: &[ExportSegment]) -> BTreeSet<usize> {
    segments
        .iter()
        .map(|segment| segment.index as usize)
        .collect()
}

/// Join gate (T251): `Some(error)` unless every planned index is in
/// `completed`. A plan-less session (dir-scan fallback) always passes.
fn incomplete_segments_error(
    completed: &BTreeSet<usize>,
    segments: &[ExportSegment],
) -> Option<String> {
    if segments.is_empty() {
        return None;
    }
    let planned = planned_segment_indices(segments);
    if completed == &planned {
        None
    } else {
        let done = completed.intersection(&planned).count();
        let total = planned.len();
        Some(format!("not all segments complete: {done}/{total}"))
    }
}

/// Join gate (T447 #3): `Some(error)` when a session WAV was expected
/// but `export_segments_audio_finish` never finalized it. The caller
/// derives `audio_expected` from session state (an audio chunk opened
/// `audio_writer` / advanced `audio_len`); `audio_wav_path` alone does
/// not count — `start` mints it for every session. When `Some`, the
/// join must refuse instead of force-finalizing in
/// `run_export_segments_join`: an unfinished header-only WAV would
/// otherwise read as a video-only success and the audio would be lost,
/// and partial PCM would be muxed truncated. No audio expected (never
/// a chunk) keeps the draft video-only fallback; finished audio (the
/// runner's phase-gated path, incl. padded silence) passes.
fn unfinished_audio_error(
    session_id: &str,
    audio_expected: bool,
    audio_finished: bool,
) -> Option<String> {
    if audio_expected && !audio_finished {
        Some(format!(
            "export_segments_join: audio not finished for session {session_id}"
        ))
    } else {
        None
    }
}

/// `true` when a planned session has every segment reported complete
/// (Electron `SegmentSession.allComplete`; the same predicate the join
/// gate `incomplete_segments_error` enforces, T251/T76). A plan-less
/// session is never "all complete" here: with no ranges there is no
/// frame progress to report, and its join gate is skipped anyway.
fn all_segments_complete(completed: &BTreeSet<usize>, segments: &[ExportSegment]) -> bool {
    !segments.is_empty() && incomplete_segments_error(completed, segments).is_none()
}

/// Frames in the completed segments: the sum of
/// `endFrame - startFrame` over planned segments whose index is in
/// `completed` (Electron `SegmentSession.framesDone` restricted to
/// finished segments, which count in full; Rust has no per-frame
/// `reportProgress`, only segment completions).
fn frames_done_for(completed: &BTreeSet<usize>, segments: &[ExportSegment]) -> u64 {
    segments
        .iter()
        .filter(|segment| completed.contains(&(segment.index as usize)))
        .fold(0u64, |frames_done, segment| {
            frames_done.saturating_add(segment.end_frame.saturating_sub(segment.start_frame))
        })
}

/// Effective `totalFrames` for a progress payload: the summed planned
/// ranges when a plan exists (identical to `Session.total_frames` for
/// validated/derived tilings, and the value `frames_done_for` reaches
/// exactly at completion so the frontend's all-rendered check fires),
/// else the session's stored total (0 for a plan-less session).
fn effective_total_frames(segments: &[ExportSegment], session_total_frames: u64) -> u64 {
    if segments.is_empty() {
        session_total_frames
    } else {
        segments
            .iter()
            .fold(0u64, |total, segment| {
                total.saturating_add(segment.end_frame.saturating_sub(segment.start_frame))
            })
    }
}

/// Electron `maybeAssemble` / segment-progress phase names. The
/// editor (`parallel-segment-export.ts`) treats a progress event with
/// `framesDone >= totalFrames` as the Tauri join trigger UNLESS the
/// phase is `"Rendering audio"` — so completion must report that
/// phase (and must not trigger the join) until the audio WAV is
/// finished, after which `"Joining segments"` triggers it.
fn progress_phase(all_complete: bool, audio_finished: bool) -> &'static str {
    if all_complete && audio_finished {
        "Joining segments"
    } else if all_complete {
        "Rendering audio"
    } else {
        "Rendering segments"
    }
}

// ---------------------------------------------------------------------------
// Segment derivation: explicit plans, else simplified planSegments
// ---------------------------------------------------------------------------

struct ForbiddenSpan {
    start_frame: u64,
    end_frame: u64,
}

fn frame_in_span(frame: u64, spans: &[ForbiddenSpan]) -> bool {
    spans
        .iter()
        .any(|span| frame > span.start_frame && frame < span.end_frame)
}

fn parse_cut_frames(objs: &[&Value]) -> Vec<u64> {
    for obj in objs {
        if let Some(items) = obj.get("cutFrames").and_then(Value::as_array) {
            return items
                .iter()
                .filter_map(|item| json_f64(Some(item)))
                .filter(|frame| *frame > 0.0)
                .map(|frame| frame.round() as u64)
                .collect();
        }
    }
    Vec::new()
}

fn parse_forbidden_spans(objs: &[&Value]) -> Vec<ForbiddenSpan> {
    for obj in objs {
        if let Some(items) = obj.get("forbiddenSpans").and_then(Value::as_array) {
            return items
                .iter()
                .filter_map(|item| {
                    let start = json_f64(item.get("startFrame"))?.round();
                    let end = json_f64(item.get("endFrame"))?.round();
                    if start < 0.0 || end <= start {
                        return None;
                    }
                    Some(ForbiddenSpan {
                        start_frame: start as u64,
                        end_frame: end as u64,
                    })
                })
                .collect();
        }
    }
    Vec::new()
}

/// Explicit frame count (`totalFrames`) from start/settings, if any —
/// distinct from the duration estimate below (a plan validated against
/// an estimate could fail on rounding).
fn explicit_total_frames(start: &Value, settings: &Value) -> Option<u64> {
    first_f64(&[start, settings], &["totalFrames", "total_frames"]).and_then(|frames| {
        if frames <= 0.0 {
            None
        } else {
            Some(frames.floor() as u64)
        }
    })
}

/// Duration-estimated total, mirroring `segmentInputsFor`:
/// `rangeStart = range.startTime ?? 0`,
/// `rangeEnd = min(range.endTime ?? timelineEnd, timelineEnd)`,
/// `total = max(1, ceil((rangeEnd - rangeStart) * fps - 1e-7))`.
/// There is no project here, so `timelineEnd` comes from duration
/// fields (`settings.duration` / `timeline.duration` / ...).
fn estimate_total_frames(
    start: &Value,
    settings: &Value,
    snapshot_ref: Option<&Value>,
    fps: f64,
) -> u64 {
    let mut timeline_end =
        first_f64(&[settings, start], &["timelineDuration", "duration", "durationSec", "durationSeconds", "duration_seconds"]);
    if timeline_end.is_none() {
        timeline_end = settings
            .get("timeline")
            .and_then(|timeline| json_f64(timeline.get("duration")))
            .or_else(|| {
                snapshot_ref
                    .and_then(|snapshot| snapshot.get("timeline"))
                    .and_then(|timeline| json_f64(timeline.get("duration")))
            })
            .or_else(|| {
                snapshot_ref.and_then(|snapshot| {
                    first_f64(&[snapshot], &["duration", "timelineDuration"])
                })
            });
    }
    let range = settings.get("range").or_else(|| start.get("range"));
    let range_start = range
        .and_then(|r| first_f64(&[r], &["startTime", "start"]))
        .unwrap_or(0.0);
    let mut range_end = range.and_then(|r| first_f64(&[r], &["endTime", "end"]));
    if let Some(end) = timeline_end {
        range_end = Some(match range_end {
            Some(requested) => requested.min(end),
            None => end,
        });
    }
    let Some(end) = range_end else {
        return 0;
    };
    if end <= range_start || fps <= 0.0 {
        return 0;
    }
    let frames = ((end - range_start) * fps - 1e-7).ceil();
    if frames <= 0.0 {
        0
    } else {
        frames as u64
    }
}

fn derive_frame_rate(start: &Value, settings: &Value) -> f64 {
    let fps = first_f64(&[start, settings], &["frameRate", "frame_rate", "fps"]);
    match fps {
        Some(fps) if fps > 0.0 => fps,
        _ => DEFAULT_FRAME_RATE,
    }
}

/// Port of core `planSegments` (segment-plan.ts) without the reasons
/// output: cut at clip edges nearest the ideal boundary (within a
/// third of the target), else at the ideal frame, never inside a
/// forbidden span, later segments never shorter than `min_len`.
fn plan_segments(
    total: u64,
    cut_frames: &[u64],
    forbidden: &[ForbiddenSpan],
    target: u64,
    min_len: Option<u64>,
) -> Vec<ExportSegment> {
    let target = target.max(1);
    let min_len = min_len.unwrap_or(target / 2).max(1);
    let single = |index: u64| ExportSegment {
        index,
        start_frame: 0,
        end_frame: total,
    };
    if total < target + min_len {
        return vec![single(0)];
    }
    let mut cuts: Vec<u64> = cut_frames
        .iter()
        .copied()
        .filter(|frame| *frame > 0 && *frame < total)
        .collect();
    cuts.sort_unstable();
    cuts.dedup();

    let mut boundaries: Vec<u64> = Vec::new();
    let mut previous: u64 = 0;
    let mut ideal: u64 = target;
    while ideal < total {
        let window = target / 3;
        let mut candidates: Vec<u64> = cuts
            .iter()
            .copied()
            .filter(|frame| {
                frame.abs_diff(ideal) <= window
                    && frame.checked_sub(previous).map_or(false, |gap| gap >= min_len)
                    && !frame_in_span(*frame, forbidden)
            })
            .collect();
        candidates.sort_by(|a, b| a.abs_diff(ideal).cmp(&b.abs_diff(ideal)).then(a.cmp(b)));
        let best = match candidates.first() {
            Some(best) => *best,
            None => {
                let mut candidate = ideal.max(previous + min_len);
                if let Some(span) = forbidden
                    .iter()
                    .find(|span| candidate > span.start_frame && candidate < span.end_frame)
                {
                    candidate = span.end_frame;
                }
                candidate
            }
        };
        if best <= previous || best >= total || total - best < min_len || frame_in_span(best, forbidden) {
            ideal += target;
            continue;
        }
        boundaries.push(best);
        previous = best;
        ideal = ideal.max(best) + target;
    }
    if boundaries.is_empty() {
        return vec![single(0)];
    }
    let mut edges: Vec<u64> = vec![0];
    edges.extend(boundaries);
    edges.push(total);
    edges
        .windows(2)
        .enumerate()
        .map(|(index, pair)| ExportSegment {
            index: index as u64,
            start_frame: pair[0],
            end_frame: pair[1],
        })
        .collect()
}

/// Parse and tiling-validate an explicit `segments` payload, with
/// Electron `SegmentSession`'s exact error messages.
fn parse_segments(value: &Value) -> Result<Vec<ExportSegment>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| "export_segments_start: segments must be an array".to_string())?;
    if items.is_empty() {
        return Err("export_segments_start: segments is empty".to_string());
    }
    let mut segments = Vec::with_capacity(items.len());
    let mut expected: u64 = 0;
    for (position, item) in items.iter().enumerate() {
        let start_frame = json_f64(item.get("startFrame"))
            .map(|f| f.round() as u64)
            .ok_or_else(|| {
                format!("export_segments_start: segment {position} has no startFrame")
            })?;
        let end_frame = json_f64(item.get("endFrame"))
            .map(|f| f.round() as u64)
            .ok_or_else(|| format!("export_segments_start: segment {position} has no endFrame"))?;
        let index = json_f64(item.get("index"))
            .map(|f| f.round() as u64)
            .unwrap_or(position as u64);
        if index != position as u64 || start_frame != expected || end_frame <= start_frame {
            return Err(format!(
                "The segments do not tile the export: segment {index} starts at {start_frame}, expected {expected}."
            ));
        }
        expected = end_frame;
        segments.push(ExportSegment {
            index,
            start_frame,
            end_frame,
        });
    }
    Ok(segments)
}

/// Derive the segment list + total when no explicit plan was supplied.
fn derive_segments(
    start: &Value,
    settings: &Value,
    snapshot_ref: Option<&Value>,
) -> (Vec<ExportSegment>, u64) {
    let fps = derive_frame_rate(start, settings);
    let total = explicit_total_frames(start, settings)
        .unwrap_or_else(|| estimate_total_frames(start, settings, snapshot_ref, fps));
    if total == 0 {
        return (Vec::new(), 0);
    }
    let target = first_f64(
        &[settings, start],
        &["targetSegmentFrames", "segmentFrames", "target_segment_frames", "segment_frames"],
    )
    .and_then(|frames| {
        if frames > 0.0 {
            Some(frames.round() as u64)
        } else {
            None
        }
    })
    .unwrap_or_else(|| (TARGET_SEGMENT_SECONDS * fps).round().max(1.0) as u64);
    let min_len = first_f64(&[settings, start], &["minSegmentFrames", "min_segment_frames"])
        .and_then(|frames| {
            if frames > 0.0 {
                Some(frames.floor() as u64)
            } else {
                None
            }
        });
    let cuts = parse_cut_frames(&[settings, start]);
    let forbidden = parse_forbidden_spans(&[settings, start]);
    let segments = plan_segments(total, &cuts, &forbidden, target, min_len);
    (segments, total)
}

/// Best-effort encoder name (see module gaps): explicit `encoder`
/// wins, else Electron's software fallback for the codec.
fn derive_encoder(start: &Value, settings: &Value) -> String {
    for obj in [start, settings] {
        if let Some(encoder) = json_string(obj, "encoder") {
            return encoder;
        }
    }
    let codec = json_string(start, "codec")
        .or_else(|| json_string(settings, "codec"))
        .map(|codec| codec.to_ascii_lowercase())
        .unwrap_or_else(|| "h264".to_string());
    match codec.as_str() {
        "h264" => "libx264",
        "hevc" | "h265" => "libx265",
        "prores" => "prores_ks",
        "av1" => "libsvtav1",
        "vp9" => "libvpx-vp9",
        "dnxhr" => "dnxhd",
        _ => "",
    }
    .to_string()
}

fn derive_audio_defaults(start: &Value, settings: &Value) -> (u16, u32) {
    let audio_settings = settings.get("audioSettings");
    let channels = audio_settings
        .and_then(|a| json_f64(a.get("channels")))
        .or_else(|| first_f64(&[start, settings], &["audioChannels", "channels"]))
        .map(|channels| channels.round().clamp(1.0, 64.0) as u16)
        .unwrap_or(2);
    let sample_rate = audio_settings
        .and_then(|a| json_f64(a.get("sampleRate")))
        .or_else(|| {
            first_f64(
                &[start, settings],
                &["audioSampleRate", "sampleRate", "audio_sample_rate"],
            )
        })
        .map(|rate| rate.round().clamp(1.0, 768_000.0) as u32)
        .unwrap_or(48_000);
    (channels, sample_rate)
}

// ---------------------------------------------------------------------------
// WAV finalization (buildWavHeader format, native-ffmpeg-backend.ts)
// ---------------------------------------------------------------------------

/// 44-byte PCM16 WAV header for `data_len` bytes of audio — the Rust
/// twin of `buildWavHeader(frames, channels, sampleRate)` with
/// `data_len = frames * channels * 2`.
fn build_wav_header(data_len: u64, channels: u16, sample_rate: u32) -> [u8; WAV_HEADER_BYTES] {
    let block_align = channels.saturating_mul(2);
    let byte_rate = sample_rate.saturating_mul(block_align as u32);
    let mut header = [0u8; WAV_HEADER_BYTES];
    let put = |header: &mut [u8; WAV_HEADER_BYTES], offset: usize, bytes: &[u8]| {
        header[offset..offset + bytes.len()].copy_from_slice(bytes);
    };
    put(&mut header, 0, b"RIFF");
    put(&mut header, 4, &((WAV_HEADER_BYTES as u64 - 8).wrapping_add(data_len) as u32).to_le_bytes());
    put(&mut header, 8, b"WAVE");
    put(&mut header, 12, b"fmt ");
    put(&mut header, 16, &16u32.to_le_bytes());
    put(&mut header, 20, &1u16.to_le_bytes());
    put(&mut header, 22, &channels.to_le_bytes());
    put(&mut header, 24, &sample_rate.to_le_bytes());
    put(&mut header, 28, &byte_rate.to_le_bytes());
    put(&mut header, 32, &block_align.to_le_bytes());
    put(&mut header, 34, &16u16.to_le_bytes());
    put(&mut header, 36, b"data");
    put(&mut header, 40, &(data_len as u32).to_le_bytes());
    header
}

fn has_wav_header(path: &Path) -> bool {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let mut header = [0u8; WAV_HEADER_BYTES];
    file.read_exact(&mut header).is_ok()
        && &header[0..4] == b"RIFF"
        && &header[8..12] == b"WAVE"
        && &header[36..40] == b"data"
}

/// Finalize the WAV at `path` and return its audio data length.
///
/// - Already RIFF-headed (the shim flow: the audio worker wrote and
///   patched the header itself): patch the RIFF/data size fields in
///   place from the real file length. No second header is prepended.
/// - Raw PCM (draft append flow): stream the file behind a newly built
///   header (`channels`/`sample_rate` defaults, from the start payload).
/// - Missing file: create a header-only WAV (0 frames of data).
fn finalize_wav_at_path(
    path: &Path,
    channels: u16,
    sample_rate: u32,
) -> Result<u64, String> {
    let len = match std::fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(_) => {
            let header = build_wav_header(0, channels, sample_rate);
            std::fs::write(path, header)
                .map_err(|e| format!("failed to create WAV {}: {e}", path.display()))?;
            return Ok(0);
        }
    };
    if len >= WAV_HEADER_BYTES as u64 && has_wav_header(path) {
        let data_len = len - WAV_HEADER_BYTES as u64;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|e| format!("failed to open WAV {}: {e}", path.display()))?;
        file.seek(SeekFrom::Start(4))
            .and_then(|_| file.write_all(&((WAV_HEADER_BYTES as u64 - 8).wrapping_add(data_len) as u32).to_le_bytes()))
            .and_then(|_| file.seek(SeekFrom::Start(40)))
            .and_then(|_| file.write_all(&(data_len as u32).to_le_bytes()))
            .and_then(|_| file.flush())
            .map_err(|e| format!("failed to patch WAV header {}: {e}", path.display()))?;
        return Ok(data_len);
    }

    // Raw PCM: rename aside, write header + streamed copy, drop the raw.
    let raw_path = PathBuf::from(format!("{}.raw", path.display()));
    let _ = std::fs::remove_file(&raw_path);
    std::fs::rename(path, &raw_path)
        .map_err(|e| format!("failed to stage WAV {}: {e}", path.display()))?;
    let result = (|| -> Result<u64, String> {
        let mut out = File::create(path)
            .map_err(|e| format!("failed to create WAV {}: {e}", path.display()))?;
        out.write_all(&build_wav_header(len, channels, sample_rate))
            .map_err(|e| format!("failed to write WAV header {}: {e}", path.display()))?;
        let mut input = File::open(&raw_path)
            .map_err(|e| format!("failed to read WAV {}: {e}", raw_path.display()))?;
        std::io::copy(&mut input, &mut out)
            .map_err(|e| format!("failed to finalize WAV {}: {e}", path.display()))?;
        out.flush()
            .map_err(|e| format!("failed to finalize WAV {}: {e}", path.display()))?;
        Ok(len)
    })();
    match result {
        Ok(data_len) => {
            let _ = std::fs::remove_file(&raw_path);
            Ok(data_len)
        }
        Err(error) => {
            let _ = std::fs::remove_file(path);
            let _ = std::fs::rename(&raw_path, path);
            Err(error)
        }
    }
}

// ---------------------------------------------------------------------------
// Teardown helpers (fail / cancel)
// ---------------------------------------------------------------------------

fn destroy_worker_windows(app: &AppHandle, session_id: &str) {
    // T53: one label per video worker (`segment-<id>-<idx>`), the audio
    // label (`segment-<id>-audio`) and the legacy plain video label
    // (`segment-<id>`, pre-T53). The scoped windows_aux helper enumerates
    // the live window registry and matches exactly those shapes for this
    // session at ANY index (a superset of a fixed idx 0..16 sweep, and
    // workers may exceed the 1..=8 clamp if a caller opens them), while
    // leaving other sessions' workers and `linkedcomp-*` windows alone —
    // unlike the global `aux_destroy_all_windows`. Best-effort: teardown
    // ignores errors, as before.
    let _ = super::windows_aux::aux_destroy_segment_session_windows(app, session_id);
}

fn session_is_live(state: &ExportSegmentsState, session_id: &str) -> bool {
    lock(&state.sessions)
        .get(session_id)
        .map(|session| !session.settled && !session.cancelled)
        .unwrap_or(false)
}

/// Mark the session cancelled/settled, drop its WAV writer, remove it
/// from the map, destroy its worker windows and remove its scratch
/// dir. Returns whether a session existed.
fn teardown_session(
    app: &AppHandle,
    state: &ExportSegmentsState,
    session_id: &str,
) -> bool {
    finish_session(app, state, session_id, true)
}

/// Successful-join counterpart of `teardown_session`: settle WITHOUT
/// the cancelled mark, then the same removal/windows/dir cleanup.
fn settle_session(
    app: &AppHandle,
    state: &ExportSegmentsState,
    session_id: &str,
) -> bool {
    finish_session(app, state, session_id, false)
}

fn finish_session(
    app: &AppHandle,
    state: &ExportSegmentsState,
    session_id: &str,
    cancelled: bool,
) -> bool {
    let segment_dir = {
        let mut sessions = lock(&state.sessions);
        match sessions.remove(session_id) {
            Some(mut session) => {
                session.cancelled = cancelled;
                session.settled = true;
                session.joining = false;
                drop(session.audio_writer.take());
                session.segment_dir.clone()
            }
            None => return false,
        }
    };
    if cancelled {
        // T448: kill the in-flight segment encoders before removing the
        // scratch dir, like Electron's `cancelSegmentJobs` (per-segment
        // `cancelExport`). Destroying the worker windows alone does not
        // stop them: the segment ffmpeg children are held by Rust — the
        // `TauriSegmentBackend` pipe jobs (`tauri-segment-<sessionId>-<i>`,
        // `commands/export_pipe.rs`) and any `segment_spawn` children
        // (`commands/segments.rs`) — and their JS `abort()` never runs once
        // the window is gone. The join child needs no registry entry:
        // `run_export_segments_join` polls `session_is_live` and kills
        // itself now that this removal has happened.
        if let Some(segment_state) = app.try_state::<super::segments::SegmentState>() {
            let _ = super::segments::cancel_session_children(&segment_state, session_id);
        }
        if let Some(pipe_jobs) = app.try_state::<super::export_pipe::ExportPipeJobs>() {
            let _ = super::export_pipe::cancel_pipe_jobs_with_prefix(
                &pipe_jobs,
                &format!("tauri-segment-{session_id}-"),
            );
        }
    }
    destroy_worker_windows(app, session_id);
    let _ = std::fs::remove_dir_all(&segment_dir);
    true
}

/// Clear the join guard after a failed join (session stays live).
fn clear_joining(state: &ExportSegmentsState, session_id: &str) {
    if let Some(session) = lock(&state.sessions).get_mut(session_id) {
        session.joining = false;
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// `exportSegments.start(args)` — create a session: mint the session
/// id, create `app_data_dir()/segment-sessions/<id>/`, store the
/// settings snapshot and the segment plan (explicit or derived), then
/// open the worker windows (`min(workers, segments)` video + 1 audio,
/// Electron parity — see the module docs).
/// Accepts the shim's flat `{ jobId, settings, start, segments,
/// workers }` payload; a bare `{ settings }` (draft contract) works
/// too, deriving the plan from settings fields.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // flat shim payload plus injected AppHandle/State; grouping would break invoke keys
pub async fn export_segments_start(
    app: AppHandle,
    state: State<'_, ExportSegmentsState>,
    job_id: Option<String>,
    settings: Option<Value>,
    start: Option<Value>,
    segments: Option<Value>,
    workers: Option<Value>,
    project_snapshot_ref: Option<Value>,
) -> Result<ExportSegmentsStartResult, String> {
    let settings_value = settings.unwrap_or_else(|| Value::Object(Default::default()));
    let start_value = start.unwrap_or_else(|| Value::Object(Default::default()));
    let queue_job_id = job_id.filter(|id| !id.trim().is_empty());

    let (segment_list, total_frames) = if let Some(plan) = &segments {
        let parsed = parse_segments(plan)?;
        let covered = parsed.last().map(|segment| segment.end_frame).unwrap_or(0);
        if let Some(declared) = explicit_total_frames(&start_value, &settings_value) {
            if covered != declared {
                return Err(format!(
                    "The segments cover {covered} of {declared} frames."
                ));
            }
        }
        (parsed, covered)
    } else {
        derive_segments(&start_value, &settings_value, project_snapshot_ref.as_ref())
    };

    let frame_rate = derive_frame_rate(&start_value, &settings_value);
    let worker_count = workers
        .and_then(|value| json_f64(Some(&value)))
        .map(|count| count.floor().clamp(1.0, 8.0) as u32)
        .unwrap_or(1);
    let encoder = derive_encoder(&start_value, &settings_value);
    let (audio_channels, audio_sample_rate) =
        derive_audio_defaults(&start_value, &settings_value);
    let output_path = json_string(&start_value, "outputPath")
        .or_else(|| json_string(&settings_value, "outputPath"));
    let prores = json_string(&start_value, "codec")
        .or_else(|| json_string(&settings_value, "codec"))
        .map(|codec| codec.eq_ignore_ascii_case("prores"))
        .unwrap_or(false);

    let session_id = uuid::Uuid::new_v4().to_string();
    let base_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("failed to resolve app data dir: {e}"))?;
    let segment_dir = base_dir.join("segment-sessions").join(&session_id);
    std::fs::create_dir_all(&segment_dir).map_err(|e| {
        format!(
            "failed to create segment session dir {}: {e}",
            segment_dir.display()
        )
    })?;
    let audio_wav_path = segment_dir.join("audio.wav");

    let result = ExportSegmentsStartResult {
        session_id: session_id.clone(),
        job_id: queue_job_id.clone(),
        encoder: encoder.clone(),
        total_frames,
        frame_rate,
        workers: worker_count,
        segment_dir: segment_dir.to_string_lossy().into_owned(),
        audio_wav_path: audio_wav_path.to_string_lossy().into_owned(),
    };
    let segment_count = segment_list.len();
    let _ = lock(&state.sessions).insert(
        session_id.clone(),
        Session {
            job_id: queue_job_id,
            settings: settings_value,
            start_args: start_value,
            snapshot_ref: project_snapshot_ref,
            segments: segment_list,
            total_frames,
            frame_rate,
            encoder,
            workers: worker_count,
            output_path,
            prores,
            next_index: 0,
            completed: BTreeSet::new(),
            segment_dir,
            audio_wav_path,
            audio_writer: None,
            audio_len: 0,
            audio_channels,
            audio_sample_rate,
            audio_finished: false,
            cancelled: false,
            settled: false,
            joining: false,
            error: None,
        },
    );

    // T102: open the worker windows Electron creates in `start`
    // (`min(workers, segments)` hidden video windows + 1 audio). The
    // session is already in the map, so a worker's first `init`/`next`
    // pull finds it. Best-effort per window: collect failures and log
    // them, but keep going — a surviving worker still drains the shared
    // segment cursor (partial failures are NOT emitted as an `error`
    // event, which the JS loop treats as fatal). Only if EVERY window
    // fails — Electron fails `start` when window creation throws — tear
    // the just-created session down and return the collected errors
    // instead of handing back a session with no pullers.
    let video_worker_count = std::cmp::min(worker_count as usize, segment_count);
    let mut opened = 0usize;
    let mut worker_errors: Vec<String> = Vec::new();
    for i in 0..video_worker_count {
        match crate::commands::windows_aux::segment_worker_open(
            app.clone(),
            session_id.clone(),
            Some("video".to_string()),
            Some(i as u32),
        )
        .await
        {
            Ok(_) => opened += 1,
            Err(error) => {
                eprintln!(
                    "[export_segments] video worker {i} for session {session_id} failed to open: {error}"
                );
                worker_errors.push(format!("video worker {i}: {error}"));
            }
        }
    }
    match crate::commands::windows_aux::segment_worker_open(
        app.clone(),
        session_id.clone(),
        Some("audio".to_string()),
        None,
    )
    .await
    {
        Ok(_) => opened += 1,
        Err(error) => {
            eprintln!(
                "[export_segments] audio worker for session {session_id} failed to open: {error}"
            );
            worker_errors.push(format!("audio worker: {error}"));
        }
    }
    if opened == 0 {
        teardown_session(&app, &state, &session_id);
        return Err(format!(
            "export_segments_start: failed to open any export worker windows for session {session_id}: {}",
            worker_errors.join("; ")
        ));
    }
    Ok(result)
}

/// `exportSegments.init(sessionId)` — what a worker window pulls to
/// start: the queue job id to load the snapshot by, the settings to
/// render with, and the export totals (Electron `segmentWorkerInit`).
#[tauri::command]
pub async fn export_segments_init(
    state: State<'_, ExportSegmentsState>,
    session_id: Option<String>,
    job_id: Option<String>,
) -> Result<ExportSegmentsInitResult, String> {
    let session_id = resolve_session_id("export_segments_init", session_id, job_id)?;
    let sessions = lock(&state.sessions);
    let session = sessions
        .get(&session_id)
        .filter(|session| !session.settled && !session.cancelled)
        .ok_or_else(|| NOT_RUNNING_MESSAGE.to_string())?;
    Ok(ExportSegmentsInitResult {
        session_id: session_id.clone(),
        job_id: session.job_id.clone(),
        settings: session.settings.clone(),
        total_frames: session.total_frames,
        frame_rate: session.frame_rate,
        segment_dir: session.segment_dir.to_string_lossy().into_owned(),
        audio_wav_path: session.audio_wav_path.to_string_lossy().into_owned(),
        prores: session.prores,
    })
}

/// `exportSegments.next(sessionId)` — take the next segment in
/// timeline order, or `null` when all are handed out (or the session
/// is gone/cancelled). Serializes to JSON `null`, which ends the
/// worker's pull loop.
#[tauri::command]
pub async fn export_segments_next(
    state: State<'_, ExportSegmentsState>,
    session_id: Option<String>,
    job_id: Option<String>,
) -> Result<Option<ExportSegment>, String> {
    let session_id = resolve_session_id("export_segments_next", session_id, job_id)?;
    let mut sessions = lock(&state.sessions);
    let Some(session) = sessions.get_mut(&session_id) else {
        return Ok(None);
    };
    if session.cancelled || session.settled {
        return Ok(None);
    }
    let segment = session.segments.get(session.next_index).cloned();
    if segment.is_some() {
        session.next_index += 1;
    }
    Ok(segment)
}

/// `exportSegments.completeSegment(sessionId, index)` (no bridge
/// method yet — TauriSegmentBackend invokes this command directly,
/// T251) — a worker whose segment ffmpeg exited 0 with the exact
/// expected frame count reports the segment finished. Records the
/// index in `Session.completed` and emits a `progress` event
/// (`{ sessionId, type: "progress", completed, total, framesDone,
/// totalFrames, phase }`, T315; `framesDone` sums the completed
/// segments' frame ranges). Idempotent: re-reporting an index
/// re-emits the current counts. With a plan, an unplanned index is
/// rejected; a plan-less session accepts any index (its join gate is
/// skipped anyway).
#[tauri::command]
pub async fn export_segments_complete_segment(
    app: AppHandle,
    state: State<'_, ExportSegmentsState>,
    session_id: Option<String>,
    job_id: Option<String>,
    index: Option<usize>,
) -> Result<ExportSegmentsCompleteSegmentResult, String> {
    let session_id =
        resolve_session_id("export_segments_complete_segment", session_id, job_id)?;
    let index = index
        .ok_or_else(|| "export_segments_complete_segment: index is required".to_string())?;
    let (completed, total, frames_done, total_frames, phase) = {
        let mut sessions = lock(&state.sessions);
        let session = sessions
            .get_mut(&session_id)
            .filter(|session| !session.settled && !session.cancelled)
            .ok_or_else(|| NOT_RUNNING_MESSAGE.to_string())?;
        let planned = planned_segment_indices(&session.segments);
        if !session.segments.is_empty() && !planned.contains(&index) {
            return Err(format!(
                "export_segments_complete_segment: segment {index} is not in the plan for session {session_id}"
            ));
        }
        session.completed.insert(index);
        let total = session.segments.len();
        let completed = if total > 0 {
            session.completed.intersection(&planned).count()
        } else {
            session.completed.len()
        };
        // T315: frame progress for `parallel-segment-export.ts` —
        // completed ranges summed, against the planned total.
        let total_frames = effective_total_frames(&session.segments, session.total_frames);
        let frames_done = frames_done_for(&session.completed, &session.segments);
        let frames_done = if total_frames > 0 {
            frames_done.min(total_frames)
        } else {
            frames_done
        };
        let phase = progress_phase(
            all_segments_complete(&session.completed, &session.segments),
            session.audio_finished,
        );
        (completed, total, frames_done, total_frames, phase)
    };
    let _ = app.emit(
        EXPORT_SEGMENTS_EVENT,
        ExportSegmentsProgressEvent {
            session_id: session_id.clone(),
            event_type: "progress".to_string(),
            completed,
            total,
            frames_done,
            total_frames,
            phase: phase.to_string(),
        },
    );
    Ok(ExportSegmentsCompleteSegmentResult {
        session_id,
        index,
        completed,
        total,
        frames_done,
        total_frames,
        phase: phase.to_string(),
    })
}

/// `exportSegments.writeAudioChunk(sessionId, chunk, position)` —
/// positioned write into the session WAV (Electron
/// `segmentAudioChunk`). Without `position` the chunk appends at the
/// tracked end of file (the draft append contract).
#[tauri::command]
pub async fn export_segments_audio_chunk(
    state: State<'_, ExportSegmentsState>,
    session_id: Option<String>,
    job_id: Option<String>,
    chunk: Option<Vec<u8>>,
    bytes: Option<Vec<u8>>,
    data: Option<Vec<u8>>,
    position: Option<u64>,
) -> Result<(), String> {
    let session_id =
        resolve_session_id("export_segments_audio_chunk", session_id, job_id)?;
    let bytes = chunk
        .or(bytes)
        .or(data)
        .ok_or_else(|| "export_segments_audio_chunk: chunk is required".to_string())?;
    let mut sessions = lock(&state.sessions);
    let session = sessions
        .get_mut(&session_id)
        .filter(|session| !session.settled && !session.cancelled)
        .ok_or_else(|| NOT_RUNNING_MESSAGE.to_string())?;
    if session.audio_finished {
        return Err(format!(
            "audio already finalized for segment session {session_id}"
        ));
    }
    let wav_path = session.audio_wav_path.clone();
    if session.audio_writer.is_none() {
        session.audio_writer = Some(
            // truncate(true) matches Electron's unconditional "w+" on the
            // first chunk (segment-export.ts): the writer opens once per
            // session in its fresh session dir, and later chunks (incl. the
            // offset-0 header rewrite at close) are positioned writes
            // through this same handle -- so truncation can only discard a
            // stale pre-existing file, never this session's earlier chunks.
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(&wav_path)
                .map_err(|e| format!("failed to open audio WAV {}: {e}", wav_path.display()))?,
        );
    }
    let at = position.unwrap_or(session.audio_len);
    let writer = session
        .audio_writer
        .as_mut()
        .expect("audio writer just opened");
    writer
        .seek(SeekFrom::Start(at))
        .and_then(|_| writer.write_all(&bytes))
        .map_err(|e| format!("failed to write audio chunk at {at} to {}: {e}", wav_path.display()))?;
    session.audio_len = session
        .audio_len
        .max(at.saturating_add(bytes.len() as u64));
    Ok(())
}

/// `exportSegments.finishAudio(sessionId)` — close the WAV writer and
/// finalize the container (see module docs for the adaptive header
/// handling), returning its path. Idempotent: a second call returns
/// the same path. On the FIRST finish (T315), if every planned
/// segment is already complete, emits the Electron `maybeAssemble`
/// `"Joining segments"` progress (`framesDone == totalFrames`) — the
/// counterpart of `complete_segment`'s `"Rendering audio"` progress,
/// and the event `parallel-segment-export.ts` treats as its Tauri
/// join trigger when the audio worker finishes after the segments.
#[tauri::command]
pub async fn export_segments_audio_finish(
    app: AppHandle,
    state: State<'_, ExportSegmentsState>,
    session_id: Option<String>,
    job_id: Option<String>,
) -> Result<ExportSegmentsAudioFinishResult, String> {
    let session_id =
        resolve_session_id("export_segments_audio_finish", session_id, job_id)?;
    // (completed, total, framesDone, totalFrames) of the join-ready
    // progress to emit once the lock is dropped, if this call is the
    // first finish and the segments are already all complete.
    let (result, join_ready) = {
        let mut sessions = lock(&state.sessions);
        let session = sessions
            .get_mut(&session_id)
            .filter(|session| !session.settled && !session.cancelled)
            .ok_or_else(|| NOT_RUNNING_MESSAGE.to_string())?;
        let mut join_ready = None;
        if !session.audio_finished {
            drop(session.audio_writer.take());
            session.audio_finished = true;
            let wav_path = session.audio_wav_path.clone();
            if let Err(error) =
                finalize_wav_at_path(&wav_path, session.audio_channels, session.audio_sample_rate)
            {
                session.audio_finished = false;
                return Err(error);
            }
            session.audio_len = std::fs::metadata(&session.audio_wav_path)
                .map(|metadata| metadata.len())
                .unwrap_or(session.audio_len);
            if !session.joining
                && all_segments_complete(&session.completed, &session.segments)
            {
                let total_frames =
                    effective_total_frames(&session.segments, session.total_frames);
                let frames_done =
                    frames_done_for(&session.completed, &session.segments).min(total_frames);
                if total_frames > 0 && frames_done >= total_frames {
                    let planned = planned_segment_indices(&session.segments);
                    join_ready = Some((
                        session.completed.intersection(&planned).count(),
                        session.segments.len(),
                        frames_done,
                        total_frames,
                    ));
                }
            }
        }
        (
            ExportSegmentsAudioFinishResult {
                job_id: session.job_id.clone(),
                path: session.audio_wav_path.to_string_lossy().into_owned(),
                audio_wav_path: session.audio_wav_path.to_string_lossy().into_owned(),
                session_id: session_id.clone(),
            },
            join_ready,
        )
    };
    if let Some((completed, total, frames_done, total_frames)) = join_ready {
        let _ = app.emit(
            EXPORT_SEGMENTS_EVENT,
            ExportSegmentsProgressEvent {
                session_id: session_id.clone(),
                event_type: "progress".to_string(),
                completed,
                total,
                frames_done,
                total_frames,
                // Electron `maybeAssemble` after `audio.finished`.
                phase: progress_phase(true, true).to_string(),
            },
        );
    }
    Ok(result)
}

/// `exportSegments.fail(sessionId, message)` — a worker failed:
/// notify the editor with an `error` event, then tear the session
/// down (cancelled mark, worker windows destroyed, scratch dir
/// removed). No-op for unknown/settled sessions.
#[tauri::command]
pub async fn export_segments_fail(
    app: AppHandle,
    state: State<'_, ExportSegmentsState>,
    session_id: Option<String>,
    job_id: Option<String>,
    message: Option<String>,
    error: Option<String>,
) -> Result<(), String> {
    let session_id = resolve_session_id("export_segments_fail", session_id, job_id)?;
    if !session_is_live(&state, &session_id) {
        return Ok(());
    }
    let message = message
        .or(error)
        .filter(|message| !message.trim().is_empty())
        .unwrap_or_else(|| "Export failed".to_string());
    {
        let mut sessions = lock(&state.sessions);
        if let Some(session) = sessions.get_mut(&session_id) {
            session.error = Some(message.clone());
        }
    }
    let _ = app.emit(
        EXPORT_SEGMENTS_EVENT,
        ExportSegmentsErrorEvent {
            session_id: session_id.clone(),
            event_type: "error".to_string(),
            message,
        },
    );
    teardown_session(&app, &state, &session_id);
    Ok(())
}

/// `exportSegments.cancel(sessionId)` — cancel the session: mark it
/// cancelled/settled, destroy its worker windows, close the WAV
/// writer and remove the scratch dir. Silent (no event), idempotent
/// for unknown/settled sessions — Electron `cancelSegmentExport`.
#[tauri::command]
pub async fn export_segments_cancel(
    app: AppHandle,
    state: State<'_, ExportSegmentsState>,
    session_id: Option<String>,
    job_id: Option<String>,
) -> Result<(), String> {
    let session_id = resolve_session_id("export_segments_cancel", session_id, job_id)?;
    if session_is_live(&state, &session_id) {
        teardown_session(&app, &state, &session_id);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// export_segments_join (T76 local join; see module docs)
// ---------------------------------------------------------------------------

/// Local copy of `segments::resolve_ffmpeg_path`'s resolution order
/// (that helper is private to `commands/segments.rs`): debug-only
/// `OPENREEL_FFMPEG_PATH` override, then `ffmpeg[.exe]` /
/// triple-suffixed names next to the current executable and under its
/// `binaries/` subdir, else a bare name resolved via `PATH`.
fn join_resolve_ffmpeg_path() -> PathBuf {
    #[cfg(debug_assertions)]
    {
        if let Ok(override_path) = std::env::var("OPENREEL_FFMPEG_PATH") {
            if !override_path.trim().is_empty() {
                return PathBuf::from(override_path);
            }
        }
    }
    let exe_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let triple_name = format!(
        "ffmpeg-{}{}",
        join_target_triple(),
        if cfg!(windows) { ".exe" } else { "" }
    );
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            bases.push(dir.to_path_buf());
            bases.push(dir.join("binaries"));
        }
    }
    for base in &bases {
        for name in [exe_name, triple_name.as_str()] {
            let candidate = base.join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(exe_name)
}

fn join_target_triple() -> String {
    if cfg!(all(windows, target_arch = "x86_64")) {
        return "x86_64-pc-windows-msvc".to_string();
    }
    if cfg!(all(windows, target_arch = "aarch64")) {
        return "aarch64-pc-windows-msvc".to_string();
    }
    if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        return "x86_64-apple-darwin".to_string();
    }
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return "aarch64-apple-darwin".to_string();
    }
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return "x86_64-unknown-linux-gnu".to_string();
    }
    if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        return "aarch64-unknown-linux-gnu".to_string();
    }
    format!(
        "{}-unknown-{}",
        std::env::consts::ARCH,
        std::env::consts::OS
    )
}

/// Concat-demuxer list content (Electron `concatListFor`): single quotes
/// escaped as `'\''`, one `file '...'` line per input, trailing newline.
fn join_concat_list(files: &[PathBuf]) -> String {
    let mut list = String::new();
    for file in files {
        list.push_str(&format!(
            "file '{}'\n",
            file.to_string_lossy().replace('\'', "'\\''")
        ));
    }
    list
}

/// Plan-less fallback: `segment-*.ts` / `segment-*.mov` files in the
/// session dir, sorted by numeric segment index (unparseable names last,
/// then by file name).
fn scan_segment_files(dir: &Path) -> Vec<PathBuf> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut keyed: Vec<(bool, u64, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .unwrap_or_default();
        if extension != "ts" && extension != "mov" {
            continue;
        }
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !stem.starts_with("segment-") {
            continue;
        }
        let index = stem["segment-".len()..].parse::<u64>().ok();
        keyed.push((
            index.is_none(),
            index.unwrap_or(0),
            file_name,
            path,
        ));
    }
    keyed.sort();
    keyed.into_iter().map(|(_, _, _, path)| path).collect()
}

/// Lexically absolute form of `path` with `.`/`..` resolved (no
/// filesystem access, so it also works for a not-yet-created output).
fn normalize_absolute_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_default()
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
            Component::RootDir | Component::Prefix(_) => {
                normalized.push(component.as_os_str())
            }
        }
    }
    normalized
}

fn output_is_inside_dir(output: &Path, dir: &Path) -> bool {
    normalize_absolute_path(output).starts_with(normalize_absolute_path(dir))
}

// ---------------------------------------------------------------------------
// Join extras (T448): Electron `buildAssembleArgs` parity for the final
// pass — audio re-encode, `hvc1` tag, video track timescale, chapters.
// ---------------------------------------------------------------------------

/// Port of `exactFrameRate` (smart-export.ts): NTSC rates are recognised
/// exactly (`n*1000/1001`), integers stay integers, anything else is
/// thousandths. Retained for the `video_track_timescale` test below;
/// production uses `editor_core::join_args::video_track_timescale` (T1425).
#[allow(dead_code)]
fn exact_frame_rate(fps: f64) -> (u64, u64) {
    const NTSC: [(u64, u64); 5] = [
        (24000, 1001),
        (30000, 1001),
        (60000, 1001),
        (120000, 1001),
        (48000, 1001),
    ];
    for &(num, den) in &NTSC {
        if (fps - num as f64 / den as f64).abs() < 0.005 {
            return (num, den);
        }
    }
    if fps.fract() == 0.0 && fps > 0.0 {
        (fps as u64, 1)
    } else {
        ((fps * 1000.0).round() as u64, 1000)
    }
}

/// Port of `videoTrackTimescale` (smart-export.ts): an MP4/MOV track
/// timescale in which every frame duration is a whole number of ticks
/// (30 fps -> 30000, 30000/1001 -> 30000, 23.976 -> 24000). Falls back to
/// 30000 for a non-positive/non-finite rate (sessions always derive a
/// positive rate, so this only guards hand-built snapshots). Retained
/// for the test below; production uses the identical
/// `editor_core::join_args::video_track_timescale` (T1425).
#[allow(dead_code)]
fn video_track_timescale(fps: f64) -> u64 {
    if !fps.is_finite() || fps <= 0.0 {
        return 30_000;
    }
    let (num, den) = exact_frame_rate(fps);
    if den == 1 {
        num.saturating_mul(1000)
    } else {
        num
    }
}

/// Whether the join must write `-tag:v hvc1` (Electron `buildAssembleArgs`:
/// `codec === "hevc"`): the start/settings codec spells it `hevc`/`h265`,
/// or the resolved encoder name is an x265/HEVC encoder (explicit
/// `start.encoder`, e.g. hardware names, wins in `derive_encoder`).
/// Retained for the test below; production uses the identical
/// `editor_core::join_args::join_is_hevc` (T1425; its codec match is
/// case-sensitive, as here, because the shell lowercases the codec).
#[allow(dead_code)]
fn join_is_hevc(codec: Option<&str>, encoder: &str) -> bool {
    if matches!(codec, Some("hevc" | "h265")) {
        return true;
    }
    let encoder = encoder.to_ascii_lowercase();
    encoder.contains("hevc") || encoder.contains("265")
}

/// Raw resolved join audio bitrate (Electron `buildAssembleArgs`:
/// `start.audioBitrateKbps` first (what `nativeStartFields` forwards),
/// then `settings.audioBitrateKbps`, then
/// `settings.audioSettings.bitrate`). `Some` only for a positive rate,
/// with a non-positive start/settings value falling through to
/// `audioSettings.bitrate` exactly as the old clamped helper did. No
/// clamping here (T1425): the value is handed raw to
/// `editor_core::join_args::build_concat_join_args`, which applies the
/// 32..512 clamp, so the emitted `-b:a` is unchanged.
fn join_audio_bitrate_kbps_raw(start: &Value, settings: &Value) -> Option<f64> {
    let from_settings = settings
        .get("audioSettings")
        .and_then(|audio| json_f64(audio.get("bitrate")));
    first_f64(&[start, settings], &["audioBitrateKbps"])
        .filter(|kbps| kbps.is_finite() && *kbps > 0.0)
        .or_else(|| from_settings.filter(|kbps| kbps.is_finite() && *kbps > 0.0))
}

/// Clamped form of `join_audio_bitrate_kbps_raw` (32..512), retained for
/// the test below; production passes the raw value to the join_args
/// builder, which clamps identically (T1425).
#[allow(dead_code)]
fn join_audio_bitrate_kbps(start: &Value, settings: &Value) -> Option<u64> {
    join_audio_bitrate_kbps_raw(start, settings)
        .map(|kbps| kbps.round().clamp(32.0, 512.0) as u64)
}

/// Chapters text to mux at the join, if any (Electron: `startSegmentExport`
/// accepts `chaptersMetadata` only when it is ffmetadata text and the
/// container can hold chapters, then muxes it once at the assemble pass).
/// `format` is the resolved container (`mp4`/`mov`); `None` (unknown)
/// still muxes — the join output extension is the caller's container either
/// way. Invalid/absent text yields `None` (chapters dropped, join proceeds)
/// instead of failing an otherwise-good join.
fn join_chapters_metadata(start: &Value, format: Option<&str>) -> Option<String> {
    if let Some(format) = format {
        if format != "mp4" && format != "mov" {
            return None;
        }
    }
    // Raw text, not `json_string` (which trims): Electron validates the
    // string as-is and writes it verbatim, trailing newline included.
    let text = start.get("chaptersMetadata")?.as_str()?;
    // Electron `isChaptersMetadata`: <= 256 KiB, starts with ";FFMETADATA1\n".
    if text.len() > 262_144 || !text.starts_with(";FFMETADATA1\n") {
        return None;
    }
    Some(text.to_string())
}

struct JoinSnapshot {
    job_id: Option<String>,
    encoder: String,
    workers: u32,
    segment_dir: PathBuf,
    audio_wav_path: PathBuf,
    audio_channels: u16,
    audio_sample_rate: u32,
    /// Whether the WAV was already finalized when the join snapshot was
    /// taken (if not, the snapshot closed the writer and set the flag;
    /// the actual header finalization happens just before spawning).
    audio_was_finished: bool,
    prores: bool,
    segments: Vec<ExportSegment>,
    /// Session frame rate, for `-video_track_timescale` (T448).
    frame_rate: f64,
    /// Whether the video codec is HEVC (`-tag:v hvc1`, T448).
    hevc: bool,
    /// Clamped AAC bitrate for the join audio encode, when set (T448).
    audio_bitrate_kbps: Option<u64>,
    /// Validated ffmetadata chapters to mux at the join, when supplied
    /// via `start.chaptersMetadata` (T448).
    chapters_metadata: Option<String>,
    output: PathBuf,
    output_string: String,
}

struct JoinOutcome {
    code: i32,
    stderr_tail: String,
    input_count: usize,
    has_audio: bool,
}

/// Run the concat join for a snapshotted session (the session lock is
/// NOT held here, so `cancel`/`fail` teardown can remove the session;
/// the poll loop below notices that and kills the ffmpeg child).
async fn run_export_segments_join(
    state: &ExportSegmentsState,
    session_id: &str,
    snapshot: &JoinSnapshot,
) -> Result<JoinOutcome, String> {
    // Segment inputs: the planned files sorted by index, else a dir scan.
    let segment_files: Vec<PathBuf> = if !snapshot.segments.is_empty() {
        let mut sorted = snapshot.segments.clone();
        sorted.sort_by_key(|segment| segment.index);
        let files: Vec<PathBuf> = sorted
            .iter()
            .map(|segment| {
                snapshot.segment_dir.join(format!(
                    "segment-{:04}.{}",
                    segment.index,
                    if snapshot.prores { "mov" } else { "ts" }
                ))
            })
            .collect();
        for file in &files {
            if !file.is_file() {
                return Err(format!(
                    "export_segments_join: missing segment file {} for session {session_id}",
                    file.display()
                ));
            }
        }
        files
    } else {
        let files = scan_segment_files(&snapshot.segment_dir);
        if files.is_empty() {
            return Err(format!(
                "export_segments_join: no segment files in {} for session {session_id}",
                snapshot.segment_dir.display()
            ));
        }
        files
    };

    if output_is_inside_dir(&snapshot.output, &snapshot.segment_dir) {
        return Err(format!(
            "export_segments_join: output {} is inside the segment session dir {}",
            snapshot.output.display(),
            snapshot.segment_dir.display()
        ));
    }

    // Finalize the WAV only on the path the join snapshot let through
    // unfinished: no audio chunk was ever written (video-only/draft
    // sessions, T447 #3 — expected-but-unfinished audio is refused at
    // the snapshot and never reaches here). The snapshot already
    // dropped the writer and tentatively set the flag, mirroring
    // `export_segments_audio_finish`.
    if !snapshot.audio_was_finished {
        if let Err(error) = finalize_wav_at_path(
            &snapshot.audio_wav_path,
            snapshot.audio_channels,
            snapshot.audio_sample_rate,
        ) {
            if let Some(session) = lock(&state.sessions).get_mut(session_id) {
                session.audio_finished = false;
            }
            return Err(error);
        }
    }
    // Audio is muxed only when the WAV exists with data beyond its
    // header; a header-only (or freshly created) WAV is the video-only
    // fallback for draft callers that never ran an audio worker.
    let has_audio = std::fs::metadata(&snapshot.audio_wav_path)
        .map(|metadata| metadata.len() > WAV_HEADER_BYTES as u64)
        .unwrap_or(false);

    let list_path = snapshot.segment_dir.join("concat.txt");
    std::fs::write(&list_path, join_concat_list(&segment_files)).map_err(|e| {
        format!(
            "export_segments_join: failed to write concat list {}: {e}",
            list_path.display()
        )
    })?;

    if let Some(parent) = snapshot.output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "export_segments_join: failed to create output dir {}: {e}",
                    parent.display()
                )
            })?;
        }
    }

    let ffmpeg = join_resolve_ffmpeg_path();
    let mut args: Vec<String> = vec![
        "-y".to_string(),
        "-f".to_string(),
        "concat".to_string(),
        "-safe".to_string(),
        "0".to_string(),
        "-i".to_string(),
        list_path.to_string_lossy().into_owned(),
    ];
    if has_audio {
        args.extend([
            "-i".to_string(),
            snapshot.audio_wav_path.to_string_lossy().into_owned(),
        ]);
    }
    // T448: chapters are muxed once, at this final join (Electron
    // `buildAssembleArgs` + `chapterMuxArgs`); the segment files carry
    // none. Input 0 is the concat list, 1 the WAV when present, so the
    // ffmetadata input is 2 with audio and 1 without.
    let mut chapters_input_index: Option<usize> = None;
    let mut chapters_path: Option<PathBuf> = None;
    if let Some(chapters) = &snapshot.chapters_metadata {
        let path = snapshot.segment_dir.join("chapters.ffmeta");
        std::fs::write(&path, chapters).map_err(|e| {
            format!(
                "export_segments_join: failed to write chapters file {}: {e}",
                path.display()
            )
        })?;
        chapters_input_index = Some(if has_audio { 2 } else { 1 });
        args.extend([
            "-f".to_string(),
            "ffmetadata".to_string(),
            "-i".to_string(),
            path.to_string_lossy().into_owned(),
        ]);
        chapters_path = Some(path);
    }
    // Maps come after every `-i` (ffmpeg treats options after an input as
    // that input's; Electron's `buildAssembleArgs` orders them likewise).
    if has_audio {
        args.extend([
            "-map".to_string(),
            "0:v:0".to_string(),
            "-map".to_string(),
            "1:a:0".to_string(),
        ]);
    } else {
        args.extend(["-map".to_string(), "0:v:0".to_string()]);
    }
    args.extend(["-c:v".to_string(), "copy".to_string()]);
    if snapshot.hevc {
        // Apple players require the hvc1 tag for HEVC in MP4/MOV.
        args.extend(["-tag:v".to_string(), "hvc1".to_string()]);
    }
    if has_audio {
        if snapshot.prores {
            // Electron: ProRes outputs carry `pcm_s24le` audio.
            args.extend(["-c:a".to_string(), "pcm_s24le".to_string()]);
        } else {
            // Electron encodes the session WAV to AAC for mp4/mov; copying
            // `pcm_s16le` into an MP4 leaves an `ipcm` stream many players
            // reject (T448 — the muxer accepts it, players do not).
            args.extend(["-c:a".to_string(), "aac".to_string()]);
            if let Some(kbps) = snapshot.audio_bitrate_kbps {
                args.extend(["-b:a".to_string(), format!("{kbps}k")]);
            }
        }
    }
    if let Some(index) = chapters_input_index {
        args.extend(["-map_chapters".to_string(), index.to_string()]);
    }
    args.extend([
        "-video_track_timescale".to_string(),
        video_track_timescale(snapshot.frame_rate).to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
        "-progress".to_string(),
        "pipe:2".to_string(),
        snapshot.output.to_string_lossy().into_owned(),
    ]);

    let mut child = Command::new(&ffmpeg)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!(
                "export_segments_join: failed to spawn ffmpeg ({}): {e}",
                ffmpeg.display()
            )
        })?;

    let tail: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let reader = child.stderr.take().map(|mut stderr| {
        let tail = tail.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                        let mut guard = lock(&tail);
                        guard.push_str(&text);
                        if guard.len() > JOIN_STDERR_TAIL_BYTES {
                            let mut start = guard.len() - JOIN_STDERR_TAIL_BYTES;
                            while start < guard.len() && !guard.is_char_boundary(start) {
                                start += 1;
                            }
                            guard.drain(..start);
                        }
                    }
                }
            }
        })
    });

    // Poll the child, killing it when the session disappears
    // (cancel/fail teardown).
    let mut cancelled = false;
    let status: Option<std::process::ExitStatus> = loop {
        match child.try_wait() {
            Ok(Some(exited)) => break Some(exited),
            Ok(None) => {
                if !cancelled && !session_is_live(state, session_id) {
                    cancelled = true;
                    let _ = child.kill();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(_) => break None,
        }
    };
    if let Some(reader) = reader {
        let _ = reader.join();
    }
    let stderr_tail = lock(&tail).clone();

    // ffmpeg has exited (or been killed) and consumed the chapters
    // input by now; drop the ffmeta scratch file on success and on
    // every post-wait error path below (cancelled / non-zero / wait
    // failure), since a failed join leaves the session dir live.
    if let Some(path) = &chapters_path {
        let _ = std::fs::remove_file(path);
    }

    if cancelled {
        return Err("Export cancelled".to_string());
    }
    match status {
        Some(exited) if exited.success() => Ok(JoinOutcome {
            code: exited.code().unwrap_or(0),
            stderr_tail,
            input_count: segment_files.len(),
            has_audio,
        }),
        Some(exited) => {
            let detail = stderr_tail.trim();
            Err(match exited.code() {
                Some(code) if !detail.is_empty() => {
                    format!("export_segments_join: ffmpeg exited with code {code}: {detail}")
                }
                Some(code) => {
                    format!("export_segments_join: ffmpeg exited with code {code}")
                }
                None if !detail.is_empty() => {
                    format!("export_segments_join: ffmpeg exited without a code: {detail}")
                }
                None => "export_segments_join: ffmpeg exited without a code".to_string(),
            })
        }
        None => {
            let detail = stderr_tail.trim();
            if detail.is_empty() {
                Err("export_segments_join: failed to wait for ffmpeg".to_string())
            } else {
                Err(format!(
                    "export_segments_join: failed to wait for ffmpeg: {detail}"
                ))
            }
        }
    }
}

/// `exportSegments.join(sessionId, outputPath)` — concat the session's
/// segment files (sorted by index) with `audio.wav` into the output
/// (the `outputPath` argument, falling back to `start.outputPath`).
/// With a segment plan, refuses until every planned segment was
/// reported complete (`not all segments complete: X/Y`, T251); a
/// plan-less session joins whatever the dir scan finds. On
/// success: emits the `done` event, settles the session, destroys its
/// worker windows and removes the scratch dir. On failure: clears the
/// join guard and leaves the session live for retry/`fail`/`cancel`.
#[tauri::command]
pub async fn export_segments_join(
    app: AppHandle,
    state: State<'_, ExportSegmentsState>,
    session_id: Option<String>,
    job_id: Option<String>,
    output_path: Option<String>,
    output: Option<String>,
) -> Result<ExportSegmentsJoinResult, String> {
    let session_id = resolve_session_id("export_segments_join", session_id, job_id)?;

    // Snapshot under the lock (no ffmpeg work under the lock): resolve
    // the output, reject a concurrent join, tentatively close the WAV.
    let snapshot = {
        let mut sessions = lock(&state.sessions);
        let session = sessions
            .get_mut(&session_id)
            .filter(|session| !session.settled && !session.cancelled)
            .ok_or_else(|| NOT_RUNNING_MESSAGE.to_string())?;
        if session.joining {
            return Err(format!(
                "export_segments_join: a join for session {session_id} is already running"
            ));
        }
        // T251: with a plan, every planned segment must have been
        // reported complete (plan-less dir-scan sessions skip this).
        // Checked before `joining` is set so the caller can finish the
        // remaining segments and retry the join.
        if let Some(error) = incomplete_segments_error(&session.completed, &session.segments) {
            return Err(error);
        }
        // T447 #3: never force-finalize an expected-but-unfinished WAV
        // (see `unfinished_audio_error`). Like the segment gate above,
        // checked before `joining` is set / the writer is dropped, so
        // the audio worker can still finish and the caller can retry.
        let audio_expected = session.audio_writer.is_some() || session.audio_len > 0;
        if let Some(error) =
            unfinished_audio_error(&session_id, audio_expected, session.audio_finished)
        {
            return Err(error);
        }
        let resolved_output = output_path
            .filter(|value| !value.trim().is_empty())
            .map(|value| value.trim().to_string())
            .or_else(|| {
                output
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| value.trim().to_string())
            })
            .or_else(|| session.output_path.clone())
            .ok_or_else(|| {
                "export_segments_join: outputPath is required (no outputPath argument and none stored from start)"
                    .to_string()
            })?;
        session.joining = true;
        let audio_was_finished = session.audio_finished;
        if !audio_was_finished {
            drop(session.audio_writer.take());
            session.audio_finished = true;
        }
        // T448 join extras, derived from the stored start/settings.
        let join_codec = json_string(&session.start_args, "codec")
            .or_else(|| json_string(&session.settings, "codec"))
            .map(|codec| codec.to_ascii_lowercase());
        let join_format = json_string(&session.start_args, "format")
            .or_else(|| json_string(&session.settings, "format"))
            .map(|format| format.to_ascii_lowercase())
            .or_else(|| {
                Path::new(&resolved_output)
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.to_ascii_lowercase())
            });
        let join_hevc = join_is_hevc(join_codec.as_deref(), &session.encoder);
        let join_audio_bitrate_kbps =
            join_audio_bitrate_kbps(&session.start_args, &session.settings);
        let join_chapters =
            join_chapters_metadata(&session.start_args, join_format.as_deref());
        JoinSnapshot {
            job_id: session.job_id.clone(),
            encoder: session.encoder.clone(),
            workers: session.workers,
            segment_dir: session.segment_dir.clone(),
            audio_wav_path: session.audio_wav_path.clone(),
            audio_channels: session.audio_channels,
            audio_sample_rate: session.audio_sample_rate,
            audio_was_finished,
            prores: session.prores,
            segments: session.segments.clone(),
            frame_rate: session.frame_rate,
            hevc: join_hevc,
            audio_bitrate_kbps: join_audio_bitrate_kbps,
            chapters_metadata: join_chapters,
            output: PathBuf::from(&resolved_output),
            output_string: resolved_output,
        }
    };

    let outcome =
        match run_export_segments_join(&state, &session_id, &snapshot).await {
            Ok(outcome) => outcome,
            Err(error) => {
                clear_joining(&state, &session_id);
                let _ =
                    std::fs::remove_file(snapshot.segment_dir.join("concat.txt"));
                return Err(error);
            }
        };

    // Electron `maybeAssemble`'s done event, then settle + cleanup.
    let _ = app.emit(
        EXPORT_SEGMENTS_EVENT,
        ExportSegmentsDoneEvent {
            session_id: session_id.clone(),
            event_type: "done".to_string(),
            encoder: snapshot.encoder.clone(),
            workers: snapshot.workers,
            output_path: snapshot.output_string.clone(),
        },
    );
    settle_session(&app, &state, &session_id);

    Ok(ExportSegmentsJoinResult {
        session_id,
        job_id: snapshot.job_id.clone(),
        output_path: snapshot.output_string.clone(),
        output: snapshot.output_string.clone(),
        path: snapshot.output_string.clone(),
        input_count: outcome.input_count,
        has_audio: outcome.has_audio,
        code: outcome.code,
        stderr_tail: outcome.stderr_tail,
    })
}

// ---------------------------------------------------------------------------
// Tests (pure helpers + WAV finalization on temp files)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn starts(segments: &[ExportSegment]) -> Vec<u64> {
        segments.iter().map(|segment| segment.start_frame).collect()
    }

    #[test]
    fn plan_tiles_uniformly_without_cuts() {
        let segments = plan_segments(1000, &[], &[], 180, None);
        // Boundaries every 180 frames; the 100-frame tail is >= the
        // 90-frame minimum, so it stays its own segment.
        assert_eq!(starts(&segments), vec![0, 180, 360, 540, 720, 900]);
        assert_eq!(segments.last().unwrap().end_frame, 1000);
    }

    #[test]
    fn plan_snaps_boundaries_to_nearest_cut() {
        let segments = plan_segments(1000, &[170, 365, 540, 905], &[], 180, None);
        // Not an absolute 180-grid: snapping forward to 365 carries into
        // the next ideal (max(ideal, best) + target, as in core
        // `planSegments`), so the unsnapped boundary after 540 is 725
        // and 905 then snaps exactly. 720 would need a fixed grid.
        assert_eq!(starts(&segments), vec![0, 170, 365, 540, 725, 905]);
        assert_eq!(segments.last().unwrap().end_frame, 1000);
    }

    #[test]
    fn plan_too_short_is_one_segment() {
        // total < target + minLength (180 + 90) -> single segment,
        // Electron's "too short to be worth splitting" plan.
        let segments = plan_segments(200, &[], &[], 180, None);
        assert_eq!(segments.len(), 1);
        assert_eq!((segments[0].start_frame, segments[0].end_frame), (0, 200));
    }

    #[test]
    fn explicit_total_and_duration_estimate() {
        let start = serde_json::json!({ "totalFrames": 1234 });
        let settings = serde_json::json!({ "frameRate": 30 });
        assert_eq!(explicit_total_frames(&start, &settings), Some(1234));

        // No explicit total: ceil((rangeEnd - rangeStart) * fps).
        let settings = serde_json::json!({ "frameRate": 30, "duration": 10 });
        let empty = serde_json::json!({});
        assert_eq!(estimate_total_frames(&empty, &settings, None, 30.0), 300);

        let settings = serde_json::json!({
            "frameRate": 30, "duration": 100,
            "range": { "startTime": 10, "endTime": 20 }
        });
        assert_eq!(estimate_total_frames(&empty, &settings, None, 30.0), 300);
    }

    #[test]
    fn derive_segments_from_settings_total() {
        let settings = serde_json::json!({
            "frameRate": 30, "totalFrames": 600, "segmentFrames": 200
        });
        let empty = serde_json::json!({});
        let (segments, total) = derive_segments(&empty, &settings, None);
        assert_eq!(total, 600);
        assert_eq!(starts(&segments), vec![0, 200, 400]);
    }

    #[test]
    fn parse_segments_validates_tiling() {
        let good = serde_json::json!([
            { "index": 0, "startFrame": 0, "endFrame": 100 },
            { "index": 1, "startFrame": 100, "endFrame": 250 }
        ]);
        let parsed = parse_segments(&good).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1].end_frame, 250);

        let gap = serde_json::json!([
            { "index": 0, "startFrame": 0, "endFrame": 100 },
            { "index": 1, "startFrame": 101, "endFrame": 250 }
        ]);
        let error = parse_segments(&gap).unwrap_err();
        assert_eq!(
            error,
            "The segments do not tile the export: segment 1 starts at 101, expected 100."
        );
    }

    #[test]
    fn wav_header_matches_build_wav_header_layout() {
        // 8 bytes of PCM16 stereo at 48 kHz.
        let header = build_wav_header(8, 2, 48_000);
        assert_eq!(&header[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(header[4..8].try_into().unwrap()), 36 + 8);
        assert_eq!(&header[8..12], b"WAVE");
        assert_eq!(u16::from_le_bytes(header[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(header[22..24].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(header[24..28].try_into().unwrap()), 48_000);
        assert_eq!(u32::from_le_bytes(header[28..32].try_into().unwrap()), 48_000 * 4);
        assert_eq!(u16::from_le_bytes(header[32..34].try_into().unwrap()), 4);
        assert_eq!(u16::from_le_bytes(header[34..36].try_into().unwrap()), 16);
        assert_eq!(&header[36..40], b"data");
        assert_eq!(u32::from_le_bytes(header[40..44].try_into().unwrap()), 8);
    }

    fn temp_wav(name: &str) -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "openreel-export-segments-test-{}-{}-{}",
            std::process::id(),
            name,
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("audio.wav")
    }

    #[test]
    fn finalize_prepends_header_to_raw_pcm() {
        let path = temp_wav("raw");
        let pcm: Vec<u8> = (0u8..32).collect();
        std::fs::write(&path, &pcm).unwrap();
        let data_len = finalize_wav_at_path(&path, 2, 48_000).unwrap();
        assert_eq!(data_len, 32);
        let finished = std::fs::read(&path).unwrap();
        assert_eq!(finished.len(), WAV_HEADER_BYTES + pcm.len());
        assert_eq!(&finished[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(finished[40..44].try_into().unwrap()),
            pcm.len() as u32
        );
        assert_eq!(&finished[WAV_HEADER_BYTES..], pcm.as_slice());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn finalize_patches_worker_header_without_prepending() {
        // SegmentAudioBackend flow: placeholder header at 0, PCM after
        // offset 44, header rewritten at close with a stale (0) length.
        let path = temp_wav("headed");
        let pcm: Vec<u8> = (0u8..16).collect();
        let mut file_bytes = build_wav_header(0, 2, 48_000).to_vec();
        file_bytes.extend_from_slice(&pcm);
        std::fs::write(&path, &file_bytes).unwrap();
        let data_len = finalize_wav_at_path(&path, 2, 48_000).unwrap();
        assert_eq!(data_len, pcm.len() as u64);
        let finished = std::fs::read(&path).unwrap();
        // Patched in place: same length, no second RIFF, sizes fixed.
        assert_eq!(finished.len(), file_bytes.len());
        assert_eq!(&finished[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(finished[4..8].try_into().unwrap()),
            36 + pcm.len() as u32
        );
        assert_eq!(
            u32::from_le_bytes(finished[40..44].try_into().unwrap()),
            pcm.len() as u32
        );
        assert_eq!(&finished[WAV_HEADER_BYTES..], pcm.as_slice());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn join_concat_list_escapes_single_quotes() {
        let files = vec![
            PathBuf::from(r"C:\sessions\a'b\segment-0000.ts"),
            PathBuf::from(r"C:\sessions\a'b\segment-0001.ts"),
        ];
        assert_eq!(
            join_concat_list(&files),
            "file 'C:\\sessions\\a'\\''b\\segment-0000.ts'\n\
             file 'C:\\sessions\\a'\\''b\\segment-0001.ts'\n"
        );
    }

    #[test]
    fn scan_segment_files_sorts_by_numeric_index() {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "openreel-export-segments-scan-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "segment-0010.ts",
            "segment-0002.ts",
            "segment-0000.mov",
            "audio.wav",
            "notes.txt",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let scanned = scan_segment_files(&dir);
        let names: Vec<String> = scanned
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec![
                "segment-0000.mov".to_string(),
                "segment-0002.ts".to_string(),
                "segment-0010.ts".to_string()
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn segment_completion_gate_requires_all_planned_indices() {
        let segments = vec![
            ExportSegment {
                index: 0,
                start_frame: 0,
                end_frame: 100,
            },
            ExportSegment {
                index: 1,
                start_frame: 100,
                end_frame: 250,
            },
        ];
        let none: BTreeSet<usize> = BTreeSet::new();
        assert_eq!(
            incomplete_segments_error(&none, &segments).as_deref(),
            Some("not all segments complete: 0/2")
        );
        assert_eq!(
            incomplete_segments_error(&BTreeSet::from([0usize]), &segments).as_deref(),
            Some("not all segments complete: 1/2")
        );
        assert_eq!(
            incomplete_segments_error(&BTreeSet::from([0usize, 1usize]), &segments),
            None
        );
        // Plan-less (dir-scan fallback) sessions skip the gate.
        assert_eq!(incomplete_segments_error(&none, &[]), None);
    }

    #[test]
    fn unfinished_audio_gate_refuses_expected_audio_only() {
        // T447 #3: expected (a chunk opened the writer / advanced
        // audio_len) but never finished -> refuse, no force-finalize.
        assert_eq!(
            unfinished_audio_error("s1", true, false).as_deref(),
            Some("export_segments_join: audio not finished for session s1")
        );
        // Runner-gated normal path: finished (incl. padded silence).
        assert_eq!(unfinished_audio_error("s1", true, true), None);
        // Genuinely video-only/draft: no audio chunk ever recorded.
        assert_eq!(unfinished_audio_error("s1", false, false), None);
        assert_eq!(unfinished_audio_error("s1", false, true), None);
    }

    fn segment(index: u64, start_frame: u64, end_frame: u64) -> ExportSegment {
        ExportSegment {
            index,
            start_frame,
            end_frame,
        }
    }

    #[test]
    fn progress_frames_sum_completed_segment_ranges() {
        // T315: framesDone sums only the completed segments' ranges;
        // totalFrames is the summed planned ranges (which for a tiled
        // plan equals the session total).
        let segments = vec![segment(0, 0, 100), segment(1, 100, 250), segment(2, 250, 400)];
        let completed: BTreeSet<usize> = [0, 2].into_iter().collect();
        assert_eq!(frames_done_for(&completed, &segments), 100 + 150);
        assert_eq!(effective_total_frames(&segments, 999), 400);
        assert_eq!(effective_total_frames(&[], 999), 999);
        assert!(!all_segments_complete(&completed, &segments));

        let all: BTreeSet<usize> = [0, 1, 2].into_iter().collect();
        assert_eq!(frames_done_for(&all, &segments), 400);
        assert!(all_segments_complete(&all, &segments));
        // Plan-less sessions are never all-complete (no ranges).
        assert!(!all_segments_complete(&all, &[]));
    }

    #[test]
    fn progress_phase_matches_electron_maybe_assemble() {
        // The editor must not join on "Rendering audio" (frames done
        // but audio pending); "Joining segments" is its join trigger.
        assert_eq!(progress_phase(false, false), "Rendering segments");
        assert_eq!(progress_phase(false, true), "Rendering segments");
        assert_eq!(progress_phase(true, false), "Rendering audio");
        assert_eq!(progress_phase(true, true), "Joining segments");
    }

    #[test]
    fn join_timescale_matches_video_track_timescale() {
        // T448: Electron `videoTrackTimescale(frameRate)`.
        assert_eq!(video_track_timescale(30.0), 30_000);
        assert_eq!(video_track_timescale(25.0), 25_000);
        assert_eq!(video_track_timescale(30000.0 / 1001.0), 30_000);
        assert_eq!(video_track_timescale(29.97), 30_000);
        assert_eq!(video_track_timescale(24000.0 / 1001.0), 24_000);
        assert_eq!(video_track_timescale(23.976), 24_000);
        assert_eq!(video_track_timescale(60000.0 / 1001.0), 60_000);
        // Non-positive / non-finite guard.
        assert_eq!(video_track_timescale(0.0), 30_000);
        assert_eq!(video_track_timescale(f64::NAN), 30_000);
    }

    #[test]
    fn join_hevc_detection_covers_codec_and_encoder_names() {
        // T448: `-tag:v hvc1` for HEVC, by codec spelling or encoder name.
        assert!(join_is_hevc(Some("hevc"), "libx264"));
        assert!(join_is_hevc(Some("h265"), "libx264"));
        assert!(join_is_hevc(Some("h264"), "libx265"));
        assert!(join_is_hevc(None, "hevc_nvenc"));
        assert!(!join_is_hevc(Some("h264"), "libx264"));
        assert!(!join_is_hevc(Some("prores"), "prores_ks"));
        assert!(!join_is_hevc(None, ""));
    }

    #[test]
    fn join_audio_bitrate_clamps_like_electron() {
        // T448: start field first (nativeStartFields), then settings.
        let start = serde_json::json!({ "audioBitrateKbps": 192 });
        let settings = serde_json::json!({ "audioSettings": { "bitrate": 128 } });
        assert_eq!(join_audio_bitrate_kbps(&start, &settings), Some(192));
        let empty = serde_json::json!({});
        assert_eq!(join_audio_bitrate_kbps(&empty, &settings), Some(128));
        let loud = serde_json::json!({ "audioBitrateKbps": 1000 });
        assert_eq!(join_audio_bitrate_kbps(&loud, &empty), Some(512));
        let quiet = serde_json::json!({ "audioBitrateKbps": 10 });
        assert_eq!(join_audio_bitrate_kbps(&quiet, &empty), Some(32));
        let zero = serde_json::json!({ "audioBitrateKbps": 0 });
        assert_eq!(join_audio_bitrate_kbps(&zero, &empty), None);
        assert_eq!(join_audio_bitrate_kbps(&empty, &empty), None);
    }

    #[test]
    fn join_chapters_metadata_validates_like_electron() {
        // T448: ffmetadata text only, mp4/mov only (unknown format muxes).
        let good = ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1000\ntitle=Intro\n";
        let start = serde_json::json!({ "chaptersMetadata": good });
        assert_eq!(
            join_chapters_metadata(&start, Some("mp4")).as_deref(),
            Some(good)
        );
        assert_eq!(
            join_chapters_metadata(&start, Some("mov")).as_deref(),
            Some(good)
        );
        assert_eq!(join_chapters_metadata(&start, Some("webm")), None);
        assert_eq!(
            join_chapters_metadata(&start, None).as_deref(),
            Some(good)
        );
        let bad = serde_json::json!({ "chaptersMetadata": "not ffmetadata" });
        assert_eq!(join_chapters_metadata(&bad, Some("mp4")), None);
        let header_only = serde_json::json!({ "chaptersMetadata": ";FFMETADATA1" });
        assert_eq!(join_chapters_metadata(&header_only, Some("mp4")), None);
        assert_eq!(
            join_chapters_metadata(&serde_json::json!({}), Some("mp4")),
            None
        );
    }

    #[test]
    fn progress_event_serializes_the_frontend_shape() {
        // `parallel-segment-export.ts` reads sessionId/type/
        // framesDone/totalFrames/phase off `openreel:exportSegments:event`.
        let event = ExportSegmentsProgressEvent {
            session_id: "s1".to_string(),
            event_type: "progress".to_string(),
            completed: 1,
            total: 2,
            frames_done: 100,
            total_frames: 250,
            phase: "Rendering segments".to_string(),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["sessionId"], "s1");
        assert_eq!(value["type"], "progress");
        assert_eq!(value["completed"], 1);
        assert_eq!(value["total"], 2);
        assert_eq!(value["framesDone"], 100);
        assert_eq!(value["totalFrames"], 250);
        assert_eq!(value["phase"], "Rendering segments");
    }

    #[test]
    fn output_inside_session_dir_is_detected() {
        let dir = std::env::temp_dir().join("openreel-session-dir");
        assert!(output_is_inside_dir(&dir.join("out.mp4"), &dir));
        assert!(output_is_inside_dir(
            &dir.join("nested").join("..").join("out.mp4"),
            &dir
        ));
        assert!(!output_is_inside_dir(
            &std::env::temp_dir().join("elsewhere.mp4"),
            &dir
        ));
    }
}
