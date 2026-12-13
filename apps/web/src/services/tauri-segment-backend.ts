/**
 * Tauri segment backend (T81): the video role of a parallel export in the
 * Tauri shell -- the segment-mode sibling of `TauriFFmpegBackend`
 * (`./tauri-export-backend.ts`, T21, unchanged) and of
 * `NativeFFmpegBackend`'s segment mode (`./native-ffmpeg-backend.ts`,
 * Electron). It exists so the T52 blocker in
 * `services/export-queue/segment-worker.ts` can be lifted after review:
 * that worker hands a segment descriptor (`{ sessionId, index }`) to the
 * encoder-backend factory, and neither T21 backend could accept one.
 *
 * ## Protocol vs Electron's segment session flow
 *
 * Electron (`apps/desktop/src/main/ipc/segment-export.ts` +
 * `main/sidecar/segment-session.ts` + `segment-args.ts`):
 *
 * 1. Editor calls `exportSegments.start(...)`; main mints the session,
 *    opens `min(workers, segments)` video + 1 audio `BrowserWindow`s.
 * 2. Each video worker pulls ranges with `exportSegments.next(sessionId)`
 *    and, per segment, constructs
 *    `new NativeFFmpegBackend(() => "segment", { sessionId, index })`.
 * 3. `NativeFFmpegBackend.start` sends `export.start({ ...nativeStartFields,
 *    segment: { sessionId, index } })` to main and awaits a transferred
 *    `MessagePort`. Main rewrites the whole-export args for the segment
 *    (`SegmentSession.argsFor`: `outputPath = segmentPath(index)`,
 *    `totalFrames = endFrame - startFrame`, `segment: { startFrame }`),
 *    builds segment ffmpeg argv (`buildSegmentArgs`: `-an`, `-f mpegts
 *    -muxdelay 0 -muxpreload 0 -output_ts_offset <TS_BASE + startFrame/fps>`,
 *    closed-GOP flags, `-progress pipe:2`) and spawns ffmpeg itself,
 *    streaming pipe frames from the port under a credit window.
 * 4. The audio worker (`SegmentAudioBackend`) writes the session WAV via
 *    `exportSegments.writeAudioChunk/finishAudio`; main verifies each
 *    segment's exact frame count (`SegmentSession.complete`), byte-appends
 *    the MPEG-TS segments (or concat-demuxes ProRes MOVs), muxes the WAV
 *    and emits the session `done`/`progress` events.
 *
 * Tauri (this file + `commands/export_segments.rs` T42 +
 * `commands/segments.rs` T15 + `commands/export_pipe.rs`):
 *
 * 1. Editor calls `exportSegments.start(...)` (`export_segments_start`):
 *    Rust mints the session and the scratch dir
 *    `app_data_dir()/segment-sessions/<id>/`, but opens no windows; the
 *    editor opens them (`parallel-segment-export.ts`:
 *    `segment_worker_open`), as before.
 * 2. The worker still pulls ranges with `exportSegments.next(sessionId)`
 *    (Rust `export_segments_next`, shared cursor). The backend does NOT
 *    pull again in this mode -- see "range resolution" below.
 * 3. `TauriSegmentBackend.start(settings, project)` calls
 *    `exportSegments.init(sessionId)` (`export_segments_init`, read-only
 *    and idempotent -- `segment-worker.ts` already called it to load the
 *    project snapshot) to learn the session `segmentDir`, then derives
 *    this segment's file with the T42 `Session::segment_path` naming
 *    (`segment-0000.ts`, or `.mov` for ProRes) -- the same path Rust
 *    `export_segments_join` (T76) recomputes from the session plan.
 *    Current Rust `export_segments_init` /
 *    `export_segments_next` return neither `segmentDir` nor
 *    `segmentPath`, so when neither (nor a descriptor path) is present
 *    the segment encodes to a `fs.tempFilePath` temp file instead and
 *    `finalize()` renames it to the session segment path if a late
 *    `init` exposes one (see `promoteTempSegmentIfPathKnown`). There is
 *    no MessagePort to await: Tauri invoke
 *    cannot transfer one, so frames go over the T21 pipe commands
 *    (`export_start_pipe` / `export_write_frame` / `export_end_input` /
 *    `export_cancel_pipe`, via the bridge's `startPipe`/`writeFrame`/
 *    `endInput`/`cancelPipe` when present, else direct invoke) with the
 *    invoke ack as the 1-frame backpressure, exactly like
 *    `TauriFFmpegBackend`.
 * 4. Argv comes from Rust `export_build_args` (`commands/export_args.rs`,
 *    T43 + the T81 segment mode): the ctx carries
 *    `outputPath = <segment file>` and
 *    `segment: { sessionId, index, startFrame, endFrame }`, and Rust emits
 *    the Electron `buildSegmentArgs` shape for the supported subset
 *    (SDR 8-bit h264/h265 CRF: pipe input, colour pipeline, closed GOP,
 *    `-an`, `-f mpegts -muxdelay 0 -muxpreload 0 -output_ts_offset ...`,
 *    `-progress pipe:2`, segment path last). Because the pipe job's ffmpeg
 *    already writes the segment file directly, there is deliberately NO
 *    `segment_spawn` call (`segments.rs` spawns ffmpeg with stdin nulled,
 *    so it cannot consume pipe frames anyway) and no frame copy.
 * 5. Audio role unchanged: the engine renders no audio for
 *    `segmentWindow.role === "video"`, and the separate audio worker keeps
 *    using `SegmentAudioBackend` over `exportSegments.writeAudioChunk`.
 *    For direct callers that do feed audio, this backend mirrors
 *    `TauriFFmpegBackend` minimally: buffers go to a temp WAV (finished
 *    in `closeAudio`, which is also a spawn point -- spawn is deferred
 *    to `closeAudio`/first frame) and the finished path is handed to
 *    the argv builder as `ctx.audioWavPath`. The Rust segment builder
 *    ignores it (`-an`; the session WAV is muxed at join), an injected
 *    builder may use it.
 * 6. `finalize()` ends the pipe input, waits for the ffmpeg exit event and
 *    verifies ffmpeg reported exactly `endFrame - startFrame` frames --
 *    the parity check of Electron's `SegmentSession.complete`, with its
 *    error message. Only after that (and temp promotion) it reports the
 *    segment finished to the Rust session via
 *    `export_segments_complete_segment` (bridge `exportSegments.completeSegment`
 *    when present, else direct invoke; T251), which records the index and
 *    emits the session `progress` event (`{ completed, total }` plus the
 *    Electron frame fields `framesDone`/`totalFrames`/`phase`, T315). The join
 *    itself is NOT here: `finalize()` returns `void` per
 *    `EncoderBackend`, and `getSegmentOutputPath()` exposes the finished
 *    segment file at the session path `export_segments_join` (T76)
 *    recomputes. That join exists in Rust and emits `done` on success;
 *    since T251 it also verifies `allComplete` (every planned index
 *    reported complete, plan-less sessions excepted) before its
 *    planned-file existence checks. A failed completion report throws
 *    out of `finalize()` (see `reportSegmentComplete`).
 *
 * ## Range resolution in `start()`
 *
 * Mirrors `NativeFFmpegBackend`'s constructor segment descriptor, plus a
 * pull mode for direct callers:
 *
 * - Worker mode (the integrator site below): construct with
 *   `{ sessionId, index }`. The engine calls `start` with
 *   `settings.segmentWindow = { startFrame, endFrame, role: "video" }`
 *   (set by `segment-worker.ts`), which is authoritative for the range;
 *   `next()` is never called twice for one segment.
 * - Descriptor mode: construct with `{ sessionId, index, startFrame,
 *   endFrame }` and no `segmentWindow`; the descriptor range is used.
 * - Pull mode: construct with `{ sessionId }` only (no index, no range)
 *   and no `segmentWindow`; `start()` pulls its own range via
 *   `exportSegments.next(sessionId)` (`null` = session exhausted, an
 *   error here because the engine asked for exactly one render).
 *
 * A descriptor range that disagrees with `segmentWindow`, an `index`
 * without any range, or an audio-role window all throw in `start()`
 * rather than encoding the wrong frames into the wrong file.
 *
 * ## Integrator switch site (do not apply here)
 *
 * `apps/web/src/services/export-queue/segment-worker.ts`, the video-role
 * factory line (currently line 86):
 *
 * ```ts
 * setEncoderBackendFactory(() => new NativeFFmpegBackend(() => "segment", { sessionId, index }));
 * ```
 *
 * becomes (with the import added next to the existing
 * `native-ffmpeg-backend` import):
 *
 * ```ts
 * setEncoderBackendFactory(
 *   () =>
 *     createTauriSegmentBackendIfTauri(() => "segment", { sessionId, index }) ??
 *     new NativeFFmpegBackend(() => "segment", { sessionId, index }),
 * );
 * ```
 *
 * The Electron fallback stays for non-Tauri shells because the factory
 * returns `null` off-Tauri. The audio-role line above it
 * (`new SegmentAudioBackend(sessionId)`) is untouched.
 *
 * ## Subset vs `NativeFFmpegBackend` segment mode
 *
 * Same SDR/RGBA subset as `TauriFFmpegBackend` (T21): CPU `OffscreenCanvas`
 * readback, one `export_write_frame` per frame, software libx264/libx265
 * CRF via the Rust builder. `start()` throws for colour-managed/HDR
 * output (the engine's `segmentWindow` role "video" still reaches here),
 * and ProRes segments currently fail in `export_build_args` (its codec
 * subset is h264/h265 only, so the `.mov` naming path is ready but the
 * encoder is not). No smart render (the worker already forces
 * `smartRender: false`), no GPU/YUV readback, no embedded captions or
 * chapters (Electron muxes those at join time, not per segment). Per-segment
 * completion IS reported to the session at `finalize()` (T251: one
 * `export_segments_complete_segment` call after the exit + frame-count
 * verify, which is what makes Rust emit `progress` and lets
 * `export_segments_join`, T76, verify every planned segment finished).
 *
 * The pipe job id is deterministic -- `tauri-segment-<sessionId>-<index>`
 * -- not the queue job id: `exportSegments.init` returns the queue job id
 * for snapshot loading (the worker's job, already done), while the pipe
 * registry, the `ffmpeg://<jobId>/...` events and this session's segment
 * are all keyed by session + index. Unlike T21's random ids this makes
 * the events and any duplicate-spawn rejection debuggable per segment;
 * a re-render of the same segment reuses the id only after the previous
 * job exited (the Rust waiter removes it before emitting exit).
 */
import { outputColorForExport, snapFrameRate } from "@openreel/core";
import type { EncoderBackend, Project, VideoExportSettings } from "@openreel/core";
import {
  isTauriShell,
  parseTauriFfmpegProgress,
  tauriDefaultFfmpegArgsBuilder,
  type TauriFfmpegArgsBuilder,
  type TauriFfmpegArgsContext,
} from "./tauri-export-backend";
import { buildWavHeader, encodeAudioBufferToPcm16 } from "./native-ffmpeg-backend";

const WAV_HEADER_BYTES = 44;
const BYTES_PER_SAMPLE = 2;

/** The segment descriptor a worker hands to the factory (see header). */
export interface TauriSegmentDescriptor {
  /** Canonical session id minted by `export_segments_start` (not the queue job id). */
  sessionId: string;
  /** Segment index from `exportSegments.next`; omit only in pull mode. */
  index?: number;
  /** Descriptor-mode range; omit when the engine supplies `segmentWindow`. */
  startFrame?: number;
  endFrame?: number;
  /** Explicit segment file path, when the caller (e.g. `next()` result) has one. */
  segmentPath?: string;
  /** Session scratch dir holding `segment-####.ts|.mov`, when known. */
  segmentDir?: string;
}

export interface TauriSegmentBackendOptions {
  /** Called with ffmpeg's last reported frame count (parsed from stderr). */
  onProgress?: (frame: number) => void;
  /**
   * Injected argv builder, same contract as T21's (must include `pipe:0`;
   * the ctx additionally carries `segment`). Omitted = Rust
   * `export_build_args` with the segment ctx field added.
   */
  buildArgs?: TauriFfmpegArgsBuilder;
}

/** `export_segments_init` result fields this backend reads (T42 + T81). */
export interface TauriSegmentSessionInit {
  sessionId?: string;
  jobId?: string | null;
  settings?: unknown;
  totalFrames?: number;
  frameRate?: number;
  /** Session scratch dir (`app_data_dir()/segment-sessions/<id>/`). */
  segmentDir?: string;
  /** Explicit segment file path for one index: `segmentDir/segment-####.ts|.mov`. */
  segmentPath?: string;
  audioWavPath?: string;
  /** Whether segment files are `.mov` (ProRes) instead of `.ts`. */
  prores?: boolean;
}

/** One segment handed out by `exportSegments.next`. */
export interface TauriSegmentRange {
  index: number;
  startFrame: number;
  endFrame: number;
  /** Segment file path, when the session/next payload exposes one. */
  segmentPath?: string;
  /** Session scratch dir holding the segment files, when exposed. */
  segmentDir?: string;
}

/** `TauriFfmpegArgsContext` plus the T81 segment field Rust keys on. */
export type TauriSegmentArgsContext = TauriFfmpegArgsContext & {
  segment: { sessionId: string; index: number; startFrame: number; endFrame: number };
};

/**
 * Segment file name inside the session dir -- the TS mirror of Rust
 * `Session::segment_path` and Electron `SegmentSession.segmentPath`:
 * `segment-0000.ts` (or `.mov` for ProRes), zero-padded to 4 (longer
 * indices simply grow, as `padStart(4, "0")` does in Electron).
 */
export function tauriSegmentFileName(index: number, prores: boolean): string {
  return `segment-${String(index).padStart(4, "0")}.${prores ? "mov" : "ts"}`;
}

/**
 * Full segment output path for the join step. The join is forward-slash
 * tolerant on every platform ffmpeg runs on, and Rust's concat list /
 * byte-append consumers only ever consume this string -- so a `/` join
 * is used regardless of the separator Rust used inside `segmentDir`.
 */
export function tauriSegmentOutputPath(segmentDir: string, index: number, prores: boolean): string {
  const dir = segmentDir.replace(/[\\/]+$/, "");
  return `${dir}/${tauriSegmentFileName(index, prores)}`;
}

function nonEmptyString(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value : undefined;
}

/** First non-empty string field among `keys` on an unknown payload (camelCase, then snake_case aliases). */
function stringFieldFrom(payload: unknown, keys: readonly string[]): string | undefined {
  if (!payload || typeof payload !== "object") return undefined;
  const record = payload as Record<string, unknown>;
  for (const key of keys) {
    const value = nonEmptyString(record[key]);
    if (value) return value;
  }
  return undefined;
}

/**
 * The session segment file for `index` from whatever an `init`/`next`
 * payload (or descriptor) exposes: an explicit `segmentPath`, else
 * `segmentDir` + the T42 `segment_path` name. `undefined` when the
 * payload carries neither (current Rust init/next), which `start()`
 * treats as the temp-file fallback.
 */
function segmentPathFromPayload(
  payload: unknown,
  index: number,
  prores: boolean,
): string | undefined {
  const explicit = stringFieldFrom(payload, ["segmentPath", "segment_path"]);
  if (explicit) return explicit;
  const dir = stringFieldFrom(payload, ["segmentDir", "segment_dir"]);
  return dir ? tauriSegmentOutputPath(dir, index, prores) : undefined;
}

// ---------------------------------------------------------------------------
// Global-Tauri access (the T21 helpers, mirrored locally rather than
// widening tauri-export-backend.ts's exports for its sibling).
// ---------------------------------------------------------------------------

interface TauriGlobals {
  openreel?: { __tauri?: boolean };
  __TAURI__?: {
    core?: { invoke?: (cmd: string, args?: unknown) => Promise<unknown> };
    event?: {
      listen?: (
        event: string,
        cb: (value: unknown) => void,
      ) => Promise<() => void>;
    };
  };
  __TAURI_INTERNALS__?: {
    invoke?: (cmd: string, args?: unknown) => Promise<unknown>;
    transformCallback?: (cb: (value: unknown) => void) => number;
  };
}

/** Pipe methods the bridge may grow (`window.openreel.export.*Pipe`). */
interface TauriExportPipeBridge {
  startPipe?: (jobId: string, args: string[]) => Promise<unknown>;
  writeFrame?: (jobId: string, frame: Uint8Array) => Promise<unknown>;
  endInput?: (jobId: string) => Promise<unknown>;
  cancelPipe?: (jobId: string) => Promise<unknown>;
}

function tauriInvoke(cmd: string, args?: unknown): Promise<unknown> {
  const w = window as unknown as TauriGlobals;
  const invoke = w.__TAURI__?.core?.invoke ?? w.__TAURI_INTERNALS__?.invoke;
  if (typeof invoke !== "function") {
    return Promise.reject(
      new Error(`TauriSegmentBackend: no Tauri invoke available for ${cmd}`),
    );
  }
  return invoke(cmd, args ?? {});
}

/** Subscribe to a Tauri event; never throws (no-op unsubscribe off-shell). */
function listenTauriEvent(
  event: string,
  cb: (payload: unknown) => void,
): () => void {
  const w = window as unknown as TauriGlobals;
  const deliver = (value: unknown): void => {
    try {
      const payload =
        value && typeof value === "object" && "payload" in value
          ? (value as { payload: unknown }).payload
          : value;
      cb(payload);
    } catch {
      // A throwing subscriber must not break the transport.
    }
  };
  try {
    const listen = w.__TAURI__?.event?.listen;
    if (typeof listen === "function") {
      let cancelled = false;
      let unlisten: (() => void) | undefined;
      listen(event, deliver)
        .then((fn) => {
          unlisten = fn;
          if (cancelled) {
            try {
              fn?.();
            } catch {
              // Already gone.
            }
          }
        })
        .catch(() => undefined);
      return () => {
        cancelled = true;
        try {
          unlisten?.();
        } catch {
          // Already unlistened.
        }
      };
    }
    const internals = w.__TAURI_INTERNALS__;
    if (
      typeof internals?.invoke === "function" &&
      typeof internals.transformCallback === "function"
    ) {
      // Capture the narrowed invoke: property-access narrowing does not
      // survive into the closures below (TS2722 on `internals.invoke`).
      const internalsInvoke = internals.invoke;
      let cancelled = false;
      let listenerId: number | undefined;
      const handlerId = internals.transformCallback(deliver);
      internalsInvoke("plugin:event|listen", { event, handler: handlerId })
        .then((id) => {
          listenerId = id as number;
          if (cancelled) {
            internalsInvoke("plugin:event|unlisten", { event: id }).catch(
              () => undefined,
            );
          }
        })
        .catch(() => undefined);
      return () => {
        cancelled = true;
        if (listenerId !== undefined) {
          internalsInvoke("plugin:event|unlisten", { event: listenerId }).catch(
            () => undefined,
          );
        }
      };
    }
  } catch {
    // Fall through to the no-op unsubscribe.
  }
  return () => undefined;
}

// ---------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------

export class TauriSegmentBackend implements EncoderBackend {
  readonly requiresWebCodecsClamping = false;
  // The invoke ack is the backpressure (1 frame in flight), so the engine
  // needs no extra throttling -- same reasoning as T21's credit replacement.
  readonly needsFrameThrottling = false;
  readonly normalizesProResToH264 = false;
  // Kept true for parity with the other native backends; in the video role
  // the engine renders no audio at all (`segmentWindow.role === "video"`),
  // so no audio is ever mixed into this backend in the worker role
  // (direct-caller audio is buffered to a temp WAV instead; see header).
  readonly audioBeforeVideo = true;
  readonly supportsPipelining = true;
  // Frames drain inside ffmpeg stdin; finalize() waits for process exit,
  // whose duration is unbounded (like Electron's native backend).
  readonly drivesExternalEncoder = true;

  /** Captions are muxed at join time in the Electron flow, never per segment. */
  embeddedCaptions?: { tracks: number; warnings: string[] };

  private readonly resolveOutputPath: () => string;
  private readonly segment: TauriSegmentDescriptor;
  private readonly options: TauriSegmentBackendOptions;

  private resolvedIndex: number | null = null;
  private resolvedStartFrame: number | null = null;
  private resolvedEndFrame: number | null = null;
  private segmentDir: string | null = null;
  private segmentOutputPath: string | null = null;
  /** Temp ffmpeg output used while the session segment path is unknown; renamed at finalize when it surfaces. */
  private tempSegmentPath: string | null = null;

  private jobId: string | null = null;
  private width = 0;
  private height = 0;
  private frameRate = 30;
  private timelineDurationSec = 0;

  private audioSampleRate = 48000;
  private audioChannelCount = 2;
  private audioHeaderWritten = false;
  private audioDataOffset = WAV_HEADER_BYTES;
  private audioFramesWritten = 0;
  private audioWavPath: string | undefined;
  private audioFinished = false;

  private spawnPromise: Promise<void> | null = null;
  private frameChain: Promise<void> = Promise.resolve();
  private bytesSent = 0;
  private frameCount = 0;
  private failed = false;
  private failureError: Error | null = null;
  private aborted = false;

  private progressBuf = "";
  private stderrTail = "";
  private lastFrame = 0;
  private exitCode: number | null | undefined = undefined;
  private exited: Promise<number | null> = Promise.resolve(null);
  private resolveExited: ((code: number | null) => void) | null = null;
  private unlisteners: Array<() => void> = [];

  /** Settings/project of the running segment, kept for the argv builder. */
  private startSettings: VideoExportSettings | null = null;
  private startProject: Project | null = null;

  private readback: OffscreenCanvas | null = null;
  private readbackCtx: OffscreenCanvasRenderingContext2D | null = null;

  constructor(
    resolveOutputPath: () => string,
    segment: TauriSegmentDescriptor,
    options: TauriSegmentBackendOptions = {},
  ) {
    if (typeof resolveOutputPath !== "function") {
      throw new Error("TauriSegmentBackend needs a resolveOutputPath function (the worker passes () => \"segment\", as NativeFFmpegBackend segment mode does)");
    }
    if (!segment?.sessionId?.trim()) {
      throw new Error("TauriSegmentBackend needs a segment sessionId (the id minted by export_segments_start)");
    }
    this.resolveOutputPath = resolveOutputPath;
    this.segment = segment;
    this.options = options;
  }

  /**
   * The segment file this backend encodes (or encoded), for the join step.
   * `null` until `start()` has resolved the session dir and range; after a
   * successful `finalize()` it is the finished segment's path, recomputable
   * by the join step as `tauriSegmentOutputPath(segmentDir, index, prores)`.
   */
  getSegmentOutputPath(): string | null {
    return this.segmentOutputPath;
  }

  /** Segment index once resolved (constructor descriptor or `next()` pull). */
  getSegmentIndex(): number | null {
    return this.resolvedIndex;
  }

  getBytesWritten(): number {
    return this.bytesSent;
  }

  /** Last frame count ffmpeg reported on stderr (0 before any progress). */
  getFramesWritten(): number {
    return this.lastFrame;
  }

  async start(settings: VideoExportSettings, project: Project): Promise<void> {
    if (!isTauriShell()) {
      throw new Error(
        "TauriSegmentBackend requires the Tauri shell (no __TAURI__ invoke found)",
      );
    }
    // Colour-managed/HDR frames are planar YCbCr, not the RGBA this subset
    // sends; fail here like both native backends' encoder checks do.
    if (outputColorForExport(project, settings.hdr)) {
      throw new Error(
        "Colour-managed/HDR export is not supported by TauriSegmentBackend yet (RGBA pipe only)",
      );
    }
    if (settings.segmentWindow?.role === "audio") {
      throw new Error(
        "TauriSegmentBackend is the video role of a parallel export; the audio role uses SegmentAudioBackend",
      );
    }
    const sessions = window.openreel?.exportSegments;
    if (!sessions) throw new Error("Parallel export needs the desktop app.");

    const sessionId = this.segment.sessionId;
    // init is read-only/idempotent in Rust: the worker already called it to
    // load the snapshot, and this call is how the backend learns the
    // session dir the segment file lives in (init returns the queue jobId
    // inside, but the canonical id everywhere here is the sessionId).
    const init = (await sessions.init(sessionId)) as TauriSegmentSessionInit;

    // Parity with NativeFFmpegBackend segment mode: the caller supplies a
    // resolveOutputPath (the worker passes () => "segment"), which must
    // resolve non-empty, but main/Rust replaces it with the session
    // segment file -- it is never used as the segment path here.
    if (!this.resolveOutputPath()?.trim()) {
      throw new Error("No output path resolved for Tauri segment export");
    }

    const range = await this.resolveRange(settings, sessions);
    const prores = init.prores === true || settings.codec === "prores";

    this.resolvedIndex = range.index;
    this.resolvedStartFrame = range.startFrame;
    this.resolvedEndFrame = range.endFrame;

    // Segment file resolution: explicit path/dir from the next() range,
    // the descriptor, or init (any of which future Rust may carry);
    // otherwise the temp-file fallback (current Rust init/next expose
    // neither), promoted to the session path at finalize when one
    // surfaces. `segmentDir` is kept for the join-facing recompute.
    this.segmentDir =
      stringFieldFrom(range, ["segmentDir", "segment_dir"]) ??
      nonEmptyString(this.segment.segmentDir) ??
      stringFieldFrom(init, ["segmentDir", "segment_dir"]) ??
      null;
    const sessionSegmentPath =
      segmentPathFromPayload(range, range.index, prores) ??
      segmentPathFromPayload(this.segment, range.index, prores) ??
      segmentPathFromPayload(init, range.index, prores);
    if (sessionSegmentPath) {
      this.segmentOutputPath = sessionSegmentPath;
      this.tempSegmentPath = null;
    } else {
      let tempPath: string | undefined;
      try {
        tempPath = await window.openreel?.fs.tempFilePath(prores ? "mov" : "ts");
      } catch {
        tempPath = undefined;
      }
      if (!tempPath?.trim()) {
        throw new Error(
          "export_segments_init/next did not return a segmentDir/segmentPath and no temp segment path " +
            "could be allocated via fs.tempFilePath; the segment output path cannot be resolved",
        );
      }
      this.segmentOutputPath = tempPath;
      this.tempSegmentPath = tempPath;
    }

    this.startSettings = settings;
    this.startProject = project;
    this.width = settings.width;
    this.height = settings.height;
    this.frameRate = snapFrameRate(settings.frameRate);
    this.timelineDurationSec = project.timeline.duration;
    this.audioSampleRate = settings.audioSettings.sampleRate;
    this.audioChannelCount = settings.audioSettings.channels;
    this.audioHeaderWritten = false;
    this.audioDataOffset = WAV_HEADER_BYTES;
    this.audioFramesWritten = 0;
    this.audioFinished = false;
    this.spawnPromise = null;
    this.frameChain = Promise.resolve();
    this.bytesSent = 0;
    this.frameCount = 0;
    this.failed = false;
    this.failureError = null;
    this.aborted = false;
    this.progressBuf = "";
    this.stderrTail = "";
    this.lastFrame = 0;
    this.exitCode = undefined;
    this.embeddedCaptions = undefined;

    this.jobId = `tauri-segment-${sessionId}-${range.index}`;
    this.exited = new Promise<number | null>((resolve) => {
      this.resolveExited = resolve;
    });

    // Subscribe BEFORE spawn so no early stderr/exit event is missed.
    const jobId = this.jobId;
    this.unlisteners = [
      listenTauriEvent(`ffmpeg://${jobId}/stderr`, (payload) => {
        this.onStderrLine(payload);
      }),
      listenTauriEvent(`ffmpeg://${jobId}/exit`, (payload) => {
        this.onExit(typeof payload === "number" ? payload : null);
      }),
    ];

    // Deferred spawn, mirroring TauriFFmpegBackend: ffmpeg starts on
    // closeAudio (so a finished mixdown WAV can reach the argv builder)
    // or on the first frame / finalize for the video role, which never
    // renders audio. A builder/spawn failure then surfaces at that
    // first need instead of at start().
    try {
      this.audioWavPath =
        (await window.openreel?.fs.tempFilePath("wav")) ?? undefined;
    } catch {
      this.audioWavPath = undefined;
    }
  }

  /**
   * Resolve `{ index, startFrame, endFrame }` for this render: the engine's
   * `segmentWindow` first (worker mode), then a full descriptor range, then
   * a `next()` pull (pull mode only -- an index without a range is a caller
   * bug, because the worker already advanced the cursor for that index).
   */
  private async resolveRange(
    settings: VideoExportSettings,
    sessions: NonNullable<NonNullable<Window["openreel"]>["exportSegments"]>,
  ): Promise<TauriSegmentRange> {
    const { index, startFrame, endFrame } = this.segment;
    const windowRange = settings.segmentWindow;
    if (windowRange) {
      if (startFrame !== undefined && startFrame !== windowRange.startFrame) {
        throw new Error(
          `TauriSegmentBackend: segment descriptor startFrame ${startFrame} disagrees with ` +
            `segmentWindow startFrame ${windowRange.startFrame}`,
        );
      }
      if (endFrame !== undefined && endFrame !== windowRange.endFrame) {
        throw new Error(
          `TauriSegmentBackend: segment descriptor endFrame ${endFrame} disagrees with ` +
            `segmentWindow endFrame ${windowRange.endFrame}`,
        );
      }
      if (index === undefined) {
        throw new Error(
          "TauriSegmentBackend: segmentWindow supplied without a segment index; " +
            "construct it with the index from exportSegments.next (worker mode)",
        );
      }
      return this.checkedRange(index, windowRange.startFrame, windowRange.endFrame);
    }
    if (index !== undefined && startFrame !== undefined && endFrame !== undefined) {
      return this.checkedRange(index, startFrame, endFrame);
    }
    if (index === undefined && startFrame === undefined && endFrame === undefined) {
      const pulled = (await sessions.next(this.segment.sessionId)) as TauriSegmentRange | null;
      if (!pulled) {
        throw new Error("No segment left to render in this parallel export session.");
      }
      const range = this.checkedRange(pulled.index, pulled.startFrame, pulled.endFrame);
      range.segmentPath = stringFieldFrom(pulled, ["segmentPath", "segment_path"]);
      range.segmentDir = stringFieldFrom(pulled, ["segmentDir", "segment_dir"]);
      return range;
    }
    throw new Error(
      "TauriSegmentBackend: incomplete segment descriptor " +
        `(index=${index}, startFrame=${startFrame}, endFrame=${endFrame}); pass the index from ` +
        "exportSegments.next plus the engine segmentWindow, a full descriptor range, " +
        "or neither (pull mode)",
    );
  }

  private checkedRange(index: number, startFrame: number, endFrame: number): TauriSegmentRange {
    if (!Number.isInteger(index) || index < 0) {
      throw new Error(`TauriSegmentBackend: segment index must be a non-negative integer, got ${index}`);
    }
    if (
      !Number.isInteger(startFrame) ||
      !Number.isInteger(endFrame) ||
      startFrame < 0 ||
      endFrame <= startFrame
    ) {
      throw new Error(
        `TauriSegmentBackend: invalid segment range ${startFrame}..${endFrame} for segment ${index}`,
      );
    }
    return { index, startFrame, endFrame };
  }

  /**
   * Spawn the segment ffmpeg exactly once. The argv ends at the segment
   * file (Rust `export_build_args` segment mode), so the pipe job encodes
   * the segment directly -- no `segment_spawn`, whose stdin is nulled.
   */
  private ensureSpawned(): Promise<void> {
    if (!this.spawnPromise) {
      this.spawnPromise = (async () => {
        if (this.aborted) throw new Error("Tauri segment export cancelled");
        if (!this.jobId || !this.segmentOutputPath) throw new Error("TauriSegmentBackend not started");
        if (
          this.resolvedIndex === null ||
          this.resolvedStartFrame === null ||
          this.resolvedEndFrame === null
        ) {
          throw new Error("TauriSegmentBackend not started (segment range unresolved)");
        }
        if (!this.startSettings || !this.startProject) {
          throw new Error("TauriSegmentBackend not started");
        }
        const ctx: TauriSegmentArgsContext = {
          settings: this.startSettings,
          project: this.startProject,
          outputPath: this.segmentOutputPath,
          jobId: this.jobId,
          width: this.width,
          height: this.height,
          frameRate: this.frameRate,
          // Electron's argsFor rewrites totalFrames to the segment length.
          totalFrames: this.resolvedEndFrame - this.resolvedStartFrame,
          // Only a finished WAV (closeAudio ran) may reach the builder;
          // the Rust segment builder ignores it (-an, muxed at join).
          audioWavPath: this.audioFinished ? this.audioWavPath : undefined,
          segment: {
            sessionId: this.segment.sessionId,
            index: this.resolvedIndex,
            startFrame: this.resolvedStartFrame,
            endFrame: this.resolvedEndFrame,
          },
        };
        const buildArgs = this.options.buildArgs ?? tauriDefaultFfmpegArgsBuilder;
        const args = await buildArgs(ctx);
        if (!args.includes("pipe:0")) {
          throw new Error(
            "TauriSegmentBackend argv builder must include a `pipe:0` input for the frames",
          );
        }
        await this.invokeStartPipe(this.jobId, args);
      })().catch((error: unknown) => {
        const err =
          error instanceof Error ? error : new Error(String(error));
        this.failed = true;
        this.failureError = err;
        // Unblock any finalize() already waiting on the exit promise.
        this.resolveExited?.(null);
        throw err;
      });
      // The rejection surfaces at the awaiting caller (closeAudio/first
      // frame/finalize); keep Node/browser quiet if spawn was triggered
      // fire-and-forget.
      this.spawnPromise.catch(() => undefined);
    }
    return this.spawnPromise;
  }

  addVideoFrame(frame: ImageBitmap, timestampSec: number): Promise<void> {
    // Serialize: one invoke in flight = ordering + backpressure. The
    // timestamp needs no transport (the engine numbers segment frames from
    // 0 and ffmpeg's `-r` input rate places them; the segment's place on
    // the output grid rides in the argv `-output_ts_offset` instead).
    void timestampSec;
    const run = this.frameChain.then(() => this.sendVideoFrame(frame));
    this.frameChain = run.catch(() => undefined);
    return run;
  }

  private async sendVideoFrame(frame: ImageBitmap): Promise<void> {
    try {
      if (this.aborted) throw new Error("Tauri segment export cancelled");
      if (this.failed) throw this.failureError ?? new Error("Tauri segment export failed");
      await this.ensureSpawned();
      if (this.aborted) throw new Error("Tauri segment export cancelled");
      if (this.failed) throw this.failureError ?? new Error("Tauri segment export failed");

      const rgba = this.readbackFrame(frame);
      await this.invokeWriteFrame(this.jobId!, new Uint8Array(rgba));
      this.bytesSent += rgba.byteLength;
      this.frameCount += 1;

      if (this.failed) throw this.failureError ?? new Error("Tauri segment export failed");
      if (this.exitCode !== undefined && this.exitCode !== 0) {
        throw this.failureError ??
          new Error(`ffmpeg exited with code ${this.exitCode}`);
      }
    } catch (error) {
      if (!this.aborted && !this.failed) {
        this.failed = true;
        this.failureError =
          error instanceof Error ? error : new Error(String(error));
      }
      throw error;
    } finally {
      frame.close();
    }
  }

  async addAudioBuffer(buffer: AudioBuffer): Promise<void> {
    // Minimal T21 pattern for direct callers: the video role renders no
    // audio in the worker (SegmentAudioBackend owns the session WAV),
    // but a buffer fed here is staged to this job's temp WAV -- finished
    // in closeAudio, before spawn -- rather than silently dropped.
    // Audio arriving after spawn cannot reach the argv any more.
    if (this.audioFinished || this.spawnPromise) {
      throw new Error(
        "TauriSegmentBackend: audio arrived after the segment ffmpeg spawned; " +
          "the session audio is rendered by SegmentAudioBackend and muxed at join",
      );
    }
    await this.ensureAudioHeader(buffer);
    if (!this.jobId || !this.audioWavPath) {
      throw new Error("TauriSegmentBackend not started (no audio WAV path)");
    }
    if (this.aborted) throw new Error("Tauri segment export cancelled");
    const pcm = encodeAudioBufferToPcm16(buffer, this.audioChannelCount);
    await window.openreel!.export.writeAudioChunk(
      this.jobId,
      pcm,
      this.audioDataOffset,
    );
    this.audioDataOffset += pcm.byteLength;
    this.audioFramesWritten += buffer.length;
  }

  async closeAudio(): Promise<void> {
    if (this.audioFinished) return;
    if (!this.jobId || !this.startSettings || !this.startProject) {
      throw new Error("TauriSegmentBackend not started");
    }
    if (this.aborted) throw new Error("Tauri segment export cancelled");
    if (this.audioWavPath) {
      await this.ensureAudioHeader();
      if (this.audioFramesWritten === 0) {
        await this.writeSilentAudio();
      }
      await window.openreel!.export.writeAudioChunk(
        this.jobId,
        buildWavHeader(
          this.audioFramesWritten,
          this.audioChannelCount,
          this.audioSampleRate,
        ),
        0,
      );
      await window.openreel!.export.finishAudio(this.jobId);
    }
    this.audioFinished = true;
    // T21 parity: closeAudio is a spawn point, so the argv builder sees
    // the finished WAV path. In the video role the engine may never
    // call this; the first frame / finalize spawns instead.
    await this.ensureSpawned();
  }

  private async ensureAudioHeader(buffer?: AudioBuffer): Promise<void> {
    if (buffer && this.audioFramesWritten === 0) {
      this.audioSampleRate = buffer.sampleRate;
      this.audioChannelCount = Math.max(1, buffer.numberOfChannels);
    }
    if (this.audioHeaderWritten) return;
    if (!this.jobId || !this.audioWavPath) {
      throw new Error("TauriSegmentBackend not started (no audio WAV path)");
    }
    await window.openreel!.export.writeAudioChunk(
      this.jobId,
      buildWavHeader(0, this.audioChannelCount, this.audioSampleRate),
      0,
    );
    this.audioHeaderWritten = true;
  }

  private async writeSilentAudio(): Promise<void> {
    if (!this.jobId || !this.audioWavPath) return;
    const segmentDurationSec =
      this.resolvedStartFrame !== null && this.resolvedEndFrame !== null
        ? (this.resolvedEndFrame - this.resolvedStartFrame) / this.frameRate
        : this.timelineDurationSec;
    const totalFrames = Math.max(
      1,
      Math.ceil(segmentDurationSec * this.audioSampleRate),
    );
    const maxChunkFrames = Math.max(1, this.audioSampleRate);
    let remaining = totalFrames;
    while (remaining > 0) {
      const frames = Math.min(maxChunkFrames, remaining);
      const silence = new ArrayBuffer(
        frames * this.audioChannelCount * BYTES_PER_SAMPLE,
      );
      await window.openreel!.export.writeAudioChunk(
        this.jobId,
        silence,
        this.audioDataOffset,
      );
      this.audioDataOffset += silence.byteLength;
      this.audioFramesWritten += frames;
      remaining -= frames;
    }
  }

  async finalize(): Promise<void> {
    if (!this.jobId) throw new Error("TauriSegmentBackend not started");
    try {
      if (this.aborted) throw new Error("Tauri segment export cancelled");
      await this.frameChain;
      if (this.failed) throw this.failureError ?? new Error("Tauri segment export failed");
      // Zero-frame edge (spawn is deferred to closeAudio/first frame):
      // spawn here so end/exit are real, as in T21.
      await this.ensureSpawned();
      if (this.failed) throw this.failureError ?? new Error("Tauri segment export failed");
      await this.invokeEndInput(this.jobId);
      const code = await this.exited;
      if (code !== 0) {
        const detail = this.stderrTail.trim();
        throw new Error(
          `ffmpeg exited with code ${code}${detail ? `: ${detail}` : ""}`,
        );
      }
      // Electron parity: SegmentSession.complete() refuses a segment
      // holding the wrong frame count (the join would silently shift
      // every later segment). ffmpeg's own progress count is the proof.
      if (this.resolvedIndex !== null && this.resolvedStartFrame !== null && this.resolvedEndFrame !== null) {
        const expected = this.resolvedEndFrame - this.resolvedStartFrame;
        if (this.lastFrame !== expected) {
          throw new Error(
            `Segment ${this.resolvedIndex} (frames ${this.resolvedStartFrame}-${this.resolvedEndFrame - 1}) ` +
              `holds ${this.lastFrame} of ${expected} frames.`,
          );
        }
      }
      // Temp fallback only: move the finished segment to the session
      // path when one is now known (see promoteTempSegmentIfPathKnown).
      await this.promoteTempSegmentIfPathKnown();
      // T251: exit 0 + exact frame count (+ file placed above) -- tell
      // the Rust session this segment is done so it emits `progress`
      // and the join can verify allComplete. Throws on failure (see
      // reportSegmentComplete) rather than letting finalize() succeed
      // into a session the join would hang/reject on.
      await this.reportSegmentComplete();
      if (this.frameCount > 0) {
        console.info(
          `[export] tauri-segment index=${this.resolvedIndex} frames=${this.frameCount} ` +
            `bytes=${this.bytesSent} ffmpegFrames=${this.lastFrame} ` +
            `output=${this.segmentOutputPath}`,
        );
      }
    } finally {
      this.cleanupListeners();
      this.releaseReadbackBuffers();
    }
  }

  /**
   * Temp-fallback promotion: when the segment encoded to a
   * `fs.tempFilePath` file because init/next exposed no
   * segmentDir/segmentPath at start, re-pull `init` now and rename the
   * finished file to the session segment path if one surfaces (a
   * shell carrying the T81 init fields). No path yet = the temp file
   * stays the segment output (`getSegmentOutputPath()`) and the join
   * step must place it; renaming is attempted via direct `fs_rename`
   * invoke (the bridge has no rename method), falling back to
   * `fs_copy_file` for cross-device temps.
   */
  private async promoteTempSegmentIfPathKnown(): Promise<void> {
    const temp = this.tempSegmentPath;
    if (!temp || this.resolvedIndex === null) return;
    const prores =
      this.startSettings?.codec === "prores" || this.segmentOutputPath?.endsWith(".mov") === true;
    let target =
      segmentPathFromPayload(this.segment, this.resolvedIndex, prores) ??
      (this.segmentDir ? tauriSegmentOutputPath(this.segmentDir, this.resolvedIndex, prores) : undefined);
    if (!target) {
      try {
        const sessions = window.openreel?.exportSegments;
        if (sessions) {
          const init = await sessions.init(this.segment.sessionId);
          target = segmentPathFromPayload(init, this.resolvedIndex, prores);
        }
      } catch {
        target = undefined;
      }
    }
    if (!target || target === temp) {
      console.warn(
        `[export] tauri-segment index=${this.resolvedIndex} has no session segment path ` +
          `(export_segments_init/next expose no segmentDir/segmentPath); ` +
          `finished segment left at temp path ${temp}`,
      );
      return;
    }
    try {
      await tauriInvoke("fs_rename", { fromPath: temp, toPath: target });
    } catch {
      await tauriInvoke("fs_copy_file", { fromPath: temp, toPath: target });
      try {
        await window.openreel?.fs.releaseTemp?.(temp);
      } catch {
        // Temp copy orphaned in the temp dir; the segment itself is safe.
      }
    }
    this.segmentOutputPath = target;
    this.tempSegmentPath = null;
  }

  /**
   * Report this segment finished to the Rust session
   * (`export_segments_complete_segment`, T251): records the index in
   * `Session.completed` and emits the session `progress` event
   * (`{ completed, total, framesDone, totalFrames, phase }`). Uses a bridge `exportSegments.completeSegment`
   * when the shim grows one, else direct invoke -- the same fallback
   * pattern as the pipe calls below. Called from `finalize()` only
   * after ffmpeg exited 0 and the exact frame count verified.
   *
   * Failure THROWS (wrapped, out of finalize) instead of being logged
   * and swallowed: a segment the session never hears about would leave
   * the join failing later with `not all segments complete: X/Y` (or
   * hanging the editor's done-wait), far from the segment that broke.
   * Surfacing here fails this worker while its context is intact.
   */
  private async reportSegmentComplete(): Promise<void> {
    if (this.resolvedIndex === null) return;
    const index = this.resolvedIndex;
    const sessionId = this.segment.sessionId;
    try {
      const bridge = window.openreel?.exportSegments as unknown as
        | {
            completeSegment?: (sessionId: string, index: number) => Promise<unknown>;
          }
        | undefined;
      if (typeof bridge?.completeSegment === "function") {
        await bridge.completeSegment(sessionId, index);
        return;
      }
      await tauriInvoke("export_segments_complete_segment", { sessionId, index });
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      throw new Error(
        `TauriSegmentBackend: failed to mark segment ${index} complete for session ${sessionId}: ${detail}`,
      );
    }
  }

  async abort(): Promise<void> {
    this.aborted = true;
    const jobId = this.jobId;
    try {
      // Only a spawned (or spawning) job has a Rust child to kill; an
      // unspawned abort just flips the flag ensureSpawned checks. Session
      // failure reporting stays with the worker's exportSegments.fail --
      // aborting one segment must not cancel sibling workers here.
      if (jobId && this.spawnPromise) {
        await this.invokeCancelPipe(jobId).catch((error: unknown) => {
          console.warn("[export] tauri segment cancel failed", error);
        });
      }
    } finally {
      this.cleanupListeners();
      this.releaseReadbackBuffers();
    }
  }

  // -------------------------------------------------------------------------
  // Bridge calls: `window.openreel.export` pipe methods when the bridge has
  // them, else direct invoke of the Rust command names (T21 pattern).
  // -------------------------------------------------------------------------

  private pipeBridge(): TauriExportPipeBridge | undefined {
    return window.openreel?.export as unknown as
      | TauriExportPipeBridge
      | undefined;
  }

  private async invokeStartPipe(jobId: string, args: string[]): Promise<void> {
    const bridge = this.pipeBridge();
    if (typeof bridge?.startPipe === "function") {
      await bridge.startPipe(jobId, args);
      return;
    }
    await tauriInvoke("export_start_pipe", { jobId, args });
  }

  private async invokeWriteFrame(
    jobId: string,
    frame: Uint8Array,
  ): Promise<void> {
    const bridge = this.pipeBridge();
    try {
      if (typeof bridge?.writeFrame === "function") {
        await bridge.writeFrame(jobId, frame);
        return;
      }
      await tauriInvoke("export_write_frame", { jobId, frame });
    } catch (error) {
      const detail = this.stderrTail.trim();
      throw new Error(
        `ffmpeg frame write failed: ${error instanceof Error ? error.message : String(error)}` +
          `${detail ? ` (${detail})` : ""}`,
      );
    }
  }

  private async invokeEndInput(jobId: string): Promise<void> {
    const bridge = this.pipeBridge();
    if (typeof bridge?.endInput === "function") {
      await bridge.endInput(jobId);
      return;
    }
    await tauriInvoke("export_end_input", { jobId });
  }

  private async invokeCancelPipe(jobId: string): Promise<void> {
    const bridge = this.pipeBridge();
    if (typeof bridge?.cancelPipe === "function") {
      await bridge.cancelPipe(jobId);
      return;
    }
    await tauriInvoke("export_cancel_pipe", { jobId });
  }

  // -------------------------------------------------------------------------
  // Events
  // -------------------------------------------------------------------------

  private onStderrLine(payload: unknown): void {
    const line =
      typeof payload === "string"
        ? payload
        : payload && typeof payload === "object" && "line" in payload &&
            typeof (payload as { line: unknown }).line === "string"
          ? (payload as { line: string }).line
          : String(payload ?? "");
    this.progressBuf += `${line}\n`;
    this.stderrTail = (this.stderrTail + `${line}\n`).slice(-4096);
    const parsed = parseTauriFfmpegProgress(this.progressBuf);
    if (parsed) {
      this.lastFrame = Math.max(this.lastFrame, parsed.frame);
      this.options.onProgress?.(parsed.frame);
    }
    if (this.progressBuf.length > 16384) {
      this.progressBuf = this.progressBuf.slice(-4096);
    }
  }

  private onExit(code: number | null): void {
    if (this.exitCode !== undefined) return; // emitted once; ignore dupes
    this.exitCode = code;
    if (code !== 0 && !this.aborted) {
      this.failed = true;
      const detail = this.stderrTail.trim();
      this.failureError = new Error(
        `ffmpeg exited with code ${code}${detail ? `: ${detail}` : ""}`,
      );
    }
    this.resolveExited?.(code);
  }

  private cleanupListeners(): void {
    for (const off of this.unlisteners) {
      try {
        off();
      } catch {
        // Already unlistened.
      }
    }
    this.unlisteners = [];
  }

  // -------------------------------------------------------------------------
  // Frame readback (CPU only in this subset; T21/Native add GPU/YUV paths)
  // -------------------------------------------------------------------------

  private readbackFrame(frame: ImageBitmap): ArrayBuffer {
    if (!this.readback || !this.readbackCtx) {
      this.readback = new OffscreenCanvas(this.width, this.height);
      const ctx = this.readback.getContext("2d", {
        willReadFrequently: true,
      });
      if (!ctx) {
        throw new Error("Failed to acquire 2D context for frame readback");
      }
      this.readbackCtx = ctx;
    }
    this.readbackCtx.clearRect(0, 0, this.width, this.height);
    this.readbackCtx.drawImage(frame, 0, 0);
    const { data } = this.readbackCtx.getImageData(
      0,
      0,
      this.width,
      this.height,
    );
    if (data.byteOffset === 0 && data.byteLength === data.buffer.byteLength) {
      return data.buffer as ArrayBuffer;
    }
    return data.slice().buffer as ArrayBuffer;
  }

  private releaseReadbackBuffers(): void {
    if (this.readback) {
      this.readback.width = 0;
      this.readback.height = 0;
    }
    this.readback = null;
    this.readbackCtx = null;
  }
}

/**
 * Factory for the integrator: a `TauriSegmentBackend` in a Tauri shell,
 * `null` everywhere else (Electron keeps `NativeFFmpegBackend` segment
 * mode, web never reaches a segment worker). Same shape as the Electron
 * segment site it replaces: `resolveOutputPath` first (the worker
 * passes the `() => "segment"` dummy; the session segment file replaces
 * it in `start()`), then the descriptor the worker pulled from
 * `exportSegments.next` -- `{ sessionId, index }` -- plus optional
 * progress/builder overrides.
 */
export function createTauriSegmentBackendIfTauri(
  resolveOutputPath: () => string,
  segment: { sessionId: string; index: number } & TauriSegmentDescriptor,
  options?: TauriSegmentBackendOptions,
): EncoderBackend | null {
  if (!isTauriShell()) return null;
  return new TauriSegmentBackend(resolveOutputPath, segment, options ?? {});
}
