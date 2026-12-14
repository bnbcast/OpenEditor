/**
 * Tauri export backend (T21): the `invoke`-transport sibling of
 * `NativeFFmpegBackend` (`./native-ffmpeg-backend.ts`, unchanged -- main
 * integrates the selection between them later).
 *
 * Electron's `export.start` transfers a `MessagePort`; the renderer streams
 * raw frames over it under a credit window and main pipes them to ffmpeg
 * stdin (`pipe:0`). Tauri `invoke` has no port transfer, so this backend
 * talks to the Rust pipe commands in
 * `apps/desktop-tauri/src-tauri/src/commands/export_pipe.rs` instead (they
 * must be registered by the integrator; see that file's header):
 *
 * - `export_start_pipe { jobId, args }` -- spawn ffmpeg (argv verbatim).
 * - `export_write_frame { jobId, frame }` -- one raw RGBA frame to stdin.
 * - `export_end_input { jobId }` -- drop stdin (ffmpeg EOF).
 * - `export_cancel_pipe { jobId }` -- kill ffmpeg.
 *
 * Transport access goes through `window.openreel.export` when the bridge
 * grows pipe methods (`startPipe`/`writeFrame`/`endInput`/`cancelPipe`,
 * the names the integrator should add to `desktop/tauri-bridge.ts`), and
 * falls back to direct global-Tauri `invoke` with the command names above
 * when it has not -- `tauri-bridge.ts` stays untouched by this file either
 * way. Events (`ffmpeg://<jobId>/stderr|exit`, same names as T4's
 * `ffmpeg.rs`) are subscribed via the global Tauri event API (or the
 * `__TAURI_INTERNALS__` plugin:event fallback, same logic as the bridge).
 * Listeners attach in `start()`, before any spawn, so no early
 * stderr/exit event is missed.
 *
 * Flow control: no credit window. `addVideoFrame` calls are serialized on
 * `frameChain` (one in-flight `export_write_frame`), and that invoke
 * resolves only after Rust's `write_all` returns -- i.e. after the OS pipe
 * accepted the frame -- so the ack is the backpressure signal, exactly
 * replacing one credit. Perf caveat: one JSON-serialized invoke per frame
 * (a 4K RGBA frame is ~33 MB of number-array payload) with a 1-frame
 * window is much slower than Electron's structured-clone MessagePort
 * stream (up to 16 frames / 288 MB in flight); readback cannot run ahead
 * of the encoder. Acceptable for the spike transport, not the final one.
 *
 * Subset vs `NativeFFmpegBackend` (same constructor shape --
 * `resolveOutputPath` -- and the same `EncoderBackend` core):
 * implemented: `start`, `addVideoFrame` (CPU `OffscreenCanvas` readback,
 * RGBA8 only), `addAudioBuffer`, `closeAudio` (mixdown WAV written directly
 * via the bridge's `fs.openWrite`/`fs.writeChunk`/`fs.closeWrite` to the
 * temp path from `fs.tempFilePath` -- JS-only, no Rust export-audio command;
 * deferred spawn like Electron: ffmpeg starts once the WAV is closed -- a
 * first frame arriving earlier waits on that close when a WAV path exists,
 * because Rust stages the WAV at `<path>.part` until `closeWrite` renames
 * it; with no WAV path (video-only) the first frame spawns immediately),
 * `getBytesWritten`,
 * `finalize`, `abort`, plus `onProgress` reporting parsed from stderr.
 * Not implemented (documented gaps, integrator's call): smart render
 * (no `smartRender` muxer, so the planner declines), parallel segments,
 * GPU readback / raw-YUV420 input, colour-managed/HDR output (`start`
 * throws for it instead of silently mistagging), HDR light level, and
 * chapters (nothing is sent beyond what the argv builder bakes in).
 * Embedded captions (one `subtitle` track in MP4) ARE implemented: `start`
 * writes the planned SRT payload to a temp sidecar via the fs bridge and
 * passes `ctx.captionSidecarPath` (+ `captionLanguage`) to the argv builder,
 * whose default (Rust `export_build_args`) muxes it as `mov_text`. Any other
 * embedded-caption request (CEA-608, a non-MP4 container, or more than one
 * embedded track) throws at `start` instead of silently dropping the track;
 * an injected builder must honour `captionSidecarPath` the same way.
 *
 * Argv: Rust spawns ffmpeg verbatim (T4 pattern), so the caller supplies
 * the argv builder -- the Tauri-side replacement for Electron main's
 * `resolveExportArgs` + `buildFfmpegArgs`. By default (no builder injected
 * in the constructor) the builder is `tauriDefaultFfmpegArgsBuilder`, which
 * invokes Rust `export_build_args` (`commands/export_args.rs`, T43): the
 * Electron default path only (SDR 8-bit MP4, libx264/libx265 CRF), with
 * anything else rejected `unsupported ... yet` rather than guessed. An
 * injected builder still takes priority over the default. Either way the
 * builder gets the settings, resolved output path, job id, the finished
 * audio WAV path (when the bridge has one) and the caption sidecar path
 * (when an embedded subtitle track was requested) and must return argv
 * containing a standalone `pipe:0` input and `-progress pipe:2`.
 */
import { outputColorForExport, snapFrameRate } from "@openreel/core";
import type { EncoderBackend, Project, VideoExportSettings } from "@openreel/core";
import { buildWavHeader, encodeAudioBufferToPcm16 } from "./native-ffmpeg-backend";

const WAV_HEADER_BYTES = 44;
const BYTES_PER_SAMPLE = 2;

/** Everything an argv builder needs to produce the ffmpeg command line. */
export interface TauriFfmpegArgsContext {
  settings: VideoExportSettings;
  project: Project;
  outputPath: string;
  jobId: string;
  width: number;
  height: number;
  frameRate: number;
  totalFrames: number;
  /**
   * Path of the finished mixdown WAV (audio is written before spawn, like
   * Electron), when the bridge handed out a temp path. Undefined only on
   * the video-only path (no WAV allocated, e.g. a `segmentWindow` video
   * role); a rejecting `fs.tempFilePath` throws at `start` instead (see
   * there). A builder that wants an audio input should expect the path
   * only when `closeAudio` ran with a temp path available.
   */
  audioWavPath?: string;
  /**
   * Path of a temp `.srt` sidecar holding the single embedded subtitle
   * track (`start` writes it via the fs bridge when settings ask for an
   * embedded `subtitle` track in MP4). A builder that wants the captions
   * in the file must add it as an extra ffmpeg input and mux it (the Rust
   * default builder maps it as `mov_text`); ignoring it would silently
   * drop the requested captions, so `start` rejects every embedded-caption
   * shape this backend cannot hand over this way.
   */
  captionSidecarPath?: string;
  /** ISO 639-2 language of the sidecar track (`und` when the cues carry none). */
  captionLanguage?: string;
}

/** Builds the full ffmpeg argv for `export_start_pipe` (must include `pipe:0`). */
export type TauriFfmpegArgsBuilder = (
  ctx: TauriFfmpegArgsContext,
) => string[] | Promise<string[]>;

export interface TauriFFmpegBackendOptions {
  /** Called with ffmpeg's last reported frame count (parsed from stderr). */
  onProgress?: (frame: number) => void;
}

/**
 * One `-progress pipe:2` block, parsed the Electron way
 * (`export-job.ts::parseProgressBlock`): the last `frame=` in the block and
 * whether the block ended with `progress=end`.
 */
export function parseTauriFfmpegProgress(
  block: string,
): { frame: number; done: boolean } | null {
  const matches = [...block.matchAll(/frame=(\d+)/g)];
  if (matches.length === 0) return null;
  return {
    frame: Number(matches[matches.length - 1][1]),
    done: /progress=end/.test(block),
  };
}

// ---------------------------------------------------------------------------
// Global-Tauri access (same sources `desktop/tauri-bridge.ts` uses)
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

/** True in a Tauri webview (bridge-flagged, or Tauri globals present); false in Electron/web. */
export function isTauriShell(): boolean {
  if (typeof window === "undefined") return false;
  const w = window as unknown as TauriGlobals;
  return (
    w.openreel?.__tauri === true ||
    typeof w.__TAURI__?.core?.invoke === "function" ||
    typeof w.__TAURI_INTERNALS__?.invoke === "function"
  );
}

function tauriInvoke(cmd: string, args?: unknown): Promise<unknown> {
  const w = window as unknown as TauriGlobals;
  const invoke = w.__TAURI__?.core?.invoke ?? w.__TAURI_INTERNALS__?.invoke;
  if (typeof invoke !== "function") {
    return Promise.reject(
      new Error(`TauriFFmpegBackend: no Tauri invoke available for ${cmd}`),
    );
  }
  return invoke(cmd, args ?? {});
}

/**
 * Default argv builder (T43): asks Rust `export_build_args`
 * (`apps/desktop-tauri/src-tauri/src/commands/export_args.rs`) for the
 * ffmpeg argv -- the port of Electron main's `resolveExportArgs` +
 * `buildFfmpegArgs` default path (SDR 8-bit MP4, libx264/libx265). Used by
 * `TauriFFmpegBackend` only when no builder was injected in its constructor;
 * an injected builder always takes priority. Rust rejects anything outside
 * that subset with `unsupported ... yet`, which surfaces here as the spawn
 * failure instead of a guessed command line.
 */
export async function tauriDefaultFfmpegArgsBuilder(
  ctx: TauriFfmpegArgsContext,
): Promise<string[]> {
  const args = await tauriInvoke("export_build_args", { ctx });
  if (
    !Array.isArray(args) ||
    args.some((arg) => typeof arg !== "string")
  ) {
    throw new Error(
      "export_build_args must return an array of strings (the ffmpeg argv)",
    );
  }
  return args as string[];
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
            internalsInvoke("plugin:event|unlisten", { event: id }).catch(() => undefined);
          }
        })
        .catch(() => undefined);
      return () => {
        cancelled = true;
        if (listenerId !== undefined) {
          internalsInvoke("plugin:event|unlisten", { event: listenerId }).catch(() => undefined);
        }
      };
    }
  } catch {
    // Fall through to the no-op unsubscribe.
  }
  return () => undefined;
}

function newJobId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `tauri-export-${Date.now()}-${Math.random().toString(36).slice(2)}`;
}

// ---------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------

export class TauriFFmpegBackend implements EncoderBackend {
  readonly requiresWebCodecsClamping = false;
  // The invoke ack is the backpressure (1 frame in flight), so the engine
  // needs no extra throttling -- same reasoning as the credit window.
  readonly needsFrameThrottling = false;
  readonly normalizesProResToH264 = false;
  readonly audioBeforeVideo = true;
  readonly supportsPipelining = true;
  // Frames drain inside ffmpeg stdin; finalize() waits for process exit,
  // whose duration is unbounded (like Electron's native backend).
  readonly drivesExternalEncoder = true;

  /** Embedded-caption outcome (one MP4 `subtitle` track at most; see header). */
  embeddedCaptions?: { tracks: number; warnings: string[] };

  private readonly resolveOutputPath: () => string;
  private readonly buildArgs?: TauriFfmpegArgsBuilder;
  private readonly options?: TauriFFmpegBackendOptions;

  private jobId: string | null = null;
  private width = 0;
  private height = 0;
  private frameRate = 30;
  private totalFrames = 0;
  private timelineDurationSec = 0;
  private outputPath = "";

  private audioSampleRate = 48000;
  private audioChannelCount = 2;
  private audioHeaderWritten = false;
  private audioDataOffset = WAV_HEADER_BYTES;
  private audioFramesWritten = 0;
  private audioWavPath: string | undefined;
  private captionSidecarPath: string | undefined;
  private captionLanguage: string | undefined;
  /** `fs.openWrite` handle for `audioWavPath`; opened lazily on the first
   * audio write, null before open and after close. */
  private audioWriteHandle: string | null = null;
  /** Serializes audio writes (placeholder header, PCM chunks, silent
   * padding, final header + close) so positioned writes never interleave. */
  private audioChain: Promise<void> = Promise.resolve();
  private audioClosed = false;
  /** False for a video-only segment (`segmentWindow.role === "video"`): the
   * engine then renders no audio and never calls `closeAudio`, so no WAV is
   * allocated and the first frame spawns immediately. True otherwise. */
  private audioExpected = false;
  /** Close-completed gate for the deferred spawn. Created in `start` when
   * a WAV path was allocated (before the engine's concurrent audio task
   * can finish), resolved by `closeAudio` only after `fs.closeWrite` has
   * renamed the staged `.part` WAV onto `audioWavPath`, and rejected if
   * that close fails or the export is aborted -- so a first frame that
   * beats `closeAudio` waits here instead of spawning ffmpeg against a
   * WAV that does not exist yet, and never hangs when the close cannot
   * happen. Null on the video-only path (no WAV, spawn immediately). */
  private audioClosePromise: Promise<void> | null = null;
  private resolveAudioClose: (() => void) | null = null;
  private rejectAudioClose: ((error: Error) => void) | null = null;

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

  /** Settings/project of the running export, kept for deferred spawn. */
  private startSettings: VideoExportSettings | null = null;
  private startProject: Project | null = null;

  private readback: OffscreenCanvas | null = null;
  private readbackCtx: OffscreenCanvasRenderingContext2D | null = null;

  constructor(
    resolveOutputPath: () => string,
    buildArgs?: TauriFfmpegArgsBuilder,
    options?: TauriFFmpegBackendOptions,
  ) {
    this.resolveOutputPath = resolveOutputPath;
    this.buildArgs = buildArgs;
    this.options = options;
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
        "TauriFFmpegBackend requires the Tauri shell (no __TAURI__ invoke found)",
      );
    }
    // Colour-managed/HDR frames are planar YCbCr, not the RGBA this subset
    // sends; fail here like NativeFFmpegBackend's encoder checks do.
    if (outputColorForExport(project, settings.hdr)) {
      throw new Error(
        "Colour-managed/HDR export is not supported by TauriFFmpegBackend yet (RGBA pipe only)",
      );
    }

    // Embedded captions: resolve (and write the SRT sidecar) before any job
    // state/listeners exist, so an unsupported request fails here instead of
    // producing a captionless file that reports success (see the helper).
    const captions = await this.prepareEmbeddedCaptions(settings, project);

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
    this.audioWriteHandle = null;
    this.audioChain = Promise.resolve();
    this.audioClosed = false;
    this.audioWavPath = undefined;
    this.audioExpected = settings.segmentWindow?.role !== "video";
    this.audioClosePromise = null;
    this.resolveAudioClose = null;
    this.rejectAudioClose = null;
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
    this.captionSidecarPath = captions.path;
    this.captionLanguage = captions.language;
    this.embeddedCaptions = captions.embedded;

    this.totalFrames = Math.max(
      1,
      Math.ceil(this.timelineDurationSec * settings.frameRate),
    );
    this.outputPath = this.resolveOutputPath();
    if (!this.outputPath) {
      throw new Error("No output path resolved for Tauri export");
    }

    this.jobId = newJobId();
    this.exited = new Promise<number | null>((resolve) => {
      this.resolveExited = resolve;
    });

    // Subscribe BEFORE spawn (spawn is deferred anyway, but keep the
    // invariant): early stderr/exit must not be missed.
    const jobId = this.jobId;
    this.unlisteners = [
      listenTauriEvent(`ffmpeg://${jobId}/stderr`, (payload) => {
        this.onStderrLine(payload);
      }),
      listenTauriEvent(`ffmpeg://${jobId}/exit`, (payload) => {
        this.onExit(typeof payload === "number" ? payload : null);
      }),
    ];

    // The mixdown WAV lives at a Rust-owned temp path (Electron creates it
    // main-side too). A video-only segment allocates none (its engine run
    // never closes audio). Do NOT swallow an allocation failure: with no
    // WAV path a silent timeline would spawn video-only and report
    // success, dropping the silent audio track Electron pads -- fail at
    // `start` instead, whether the bridge rejects or hands back no path.
    if (this.audioExpected) {
      try {
        this.audioWavPath =
          (await window.openreel?.fs.tempFilePath("wav")) ?? undefined;
      } catch (error) {
        this.cleanupListeners();
        throw new Error(
          `TauriFFmpegBackend failed to allocate the mixdown WAV temp path (fs.tempFilePath): ${error instanceof Error ? error.message : String(error)}`,
        );
      }
      if (!this.audioWavPath) {
        this.cleanupListeners();
        throw new Error(
          "TauriFFmpegBackend failed to allocate the mixdown WAV temp path (fs.tempFilePath): " +
            "the fs bridge is unavailable or returned no temp path, so a silent timeline would export video-only",
        );
      }
      // Deferred-spawn gate (see the field): the engine starts its audio
      // task concurrently with the video loop, so create it now, before
      // any frame can arrive; `closeAudio` settles it once the WAV file
      // actually exists under `audioWavPath`.
      this.audioClosePromise = new Promise<void>((resolve, reject) => {
        this.resolveAudioClose = resolve;
        this.rejectAudioClose = reject;
      });
      // The rejection also surfaces at the awaiting frame/`closeAudio`;
      // keep a frame-less export from reporting it as unhandled.
      this.audioClosePromise.catch(() => undefined);
    }
  }

  /**
   * Resolve an embedded-caption request into a temp `.srt` sidecar the argv
   * builder can mux, mirroring `NativeFFmpegBackend.start`'s planning
   * (`planEmbeddedCaptions` over the range-clipped cues; its `mov_text`
   * payload in MP4 is SRT text). Shapes this subset cannot embed throw here
   * -- before spawn -- rather than being silently dropped (B4): CEA-608 in
   * any container, `subtitle` outside MP4, and more than one embedded track
   * (the Rust builder takes a single sidecar input). A requested track with
   * no cues plans no payload, exactly as on Electron, and needs no sidecar.
   */
  private async prepareEmbeddedCaptions(
    settings: VideoExportSettings,
    project: Project,
  ): Promise<{
    path?: string;
    language?: string;
    embedded?: { tracks: number; warnings: string[] };
  }> {
    if (!settings.captions) return {};
    const requested = (settings.captions.tracks ?? []).filter(
      (track) => track.embedded === "subtitle" || track.embedded === "cea608",
    );
    if (!requested.length) return { embedded: { tracks: 0, warnings: [] } };

    const trackLabel = (captionTrackId: string): string =>
      captionTrackId === "" ? "the default caption track" : `caption track "${captionTrackId}"`;
    const cea608 = requested.find((track) => track.embedded === "cea608");
    if (cea608) {
      throw new Error(
        `Embedded CEA-608 captions are not supported by TauriFFmpegBackend yet (${trackLabel(cea608.captionTrackId)}): ` +
          `export with embedded "subtitle" in MP4 (muxed as mov_text) instead, or use the Electron/desktop export for CEA-608`,
      );
    }
    if (settings.format !== "mp4") {
      throw new Error(
        `Embedded subtitle captions are not supported for ${settings.format.toUpperCase()} exports by TauriFFmpegBackend yet ` +
          `(${requested.map((track) => trackLabel(track.captionTrackId)).join(", ")}): ` +
          `Tauri native export embeds captions only as a mov_text track in MP4; export to MP4 or use a sidecar caption file`,
      );
    }
    if (requested.length > 1) {
      throw new Error(
        `TauriFFmpegBackend supports one embedded caption track yet, but ${requested.length} were requested ` +
          `(${requested.map((track) => trackLabel(track.captionTrackId)).join(", ")}): ` +
          `embed only one track as "subtitle", or export the others as sidecar caption files`,
      );
    }

    const { planEmbeddedCaptions, subtitlesForRange } = await import(
      "@openreel/core/captions/caption-export"
    );
    const plan = planEmbeddedCaptions(
      subtitlesForRange(project.timeline.subtitles ?? [], settings.range),
      settings.captions,
      { format: settings.format, engine: "native", frameRate: settings.frameRate },
    );
    if (plan.payloads.length === 0) {
      return { embedded: { tracks: 0, warnings: plan.warnings } };
    }
    const payload = plan.payloads[0];
    if (!payload || plan.payloads.length > 1 || payload.kind !== "mov_text") {
      // Unreachable given the checks above (one subtitle track in MP4 plans
      // exactly one mov_text payload); refuse rather than guess.
      throw new Error(
        "TauriFFmpegBackend supports one embedded subtitle track (mov_text in MP4) yet: " +
          "the caption plan produced a shape this backend cannot mux",
      );
    }

    const fs = window.openreel?.fs;
    if (typeof fs?.tempFilePath !== "function" || typeof fs?.writeFile !== "function") {
      throw new Error(
        "TauriFFmpegBackend cannot write the embedded caption sidecar: the fs bridge " +
          "(tempFilePath/writeFile) is unavailable, so the embedded captions would be dropped",
      );
    }
    let sidecarPath: string;
    try {
      sidecarPath = await fs.tempFilePath("srt");
      await fs.writeFile(sidecarPath, payload.data);
    } catch (error) {
      throw new Error(
        `TauriFFmpegBackend failed to write the embedded caption sidecar (.srt): ${error instanceof Error ? error.message : String(error)}`,
      );
    }
    if (!sidecarPath) {
      throw new Error(
        "TauriFFmpegBackend cannot write the embedded caption sidecar: the fs bridge returned no temp path",
      );
    }
    return {
      path: sidecarPath,
      language: payload.language,
      embedded: { tracks: 1, warnings: plan.warnings },
    };
  }

  /**
   * Spawn ffmpeg exactly once, on first need (closeAudio, or the first
   * frame for a silent/video-only export). Mirrors Electron, where closing
   * the audio WAV -- not `start` -- launches the job, so the argv builder
   * already sees the finished WAV path. When a WAV path exists the first
   * frame waits for that close first (`sendVideoFrame`); only the
   * no-WAV path reaches here straight from a frame.
   */
  private ensureSpawned(
    settings: VideoExportSettings,
    project: Project,
  ): Promise<void> {
    if (!this.spawnPromise) {
      this.spawnPromise = (async () => {
        if (this.aborted) throw new Error("Tauri export cancelled");
        if (!this.jobId) throw new Error("TauriFFmpegBackend not started");
        // Injected builder wins; otherwise the Rust default builder
        // (`export_build_args`, T43) ports Electron's resolveExportArgs +
        // buildFfmpegArgs default path.
        const buildArgs = this.buildArgs ?? tauriDefaultFfmpegArgsBuilder;
        const args = await buildArgs({
          settings,
          project,
          outputPath: this.outputPath,
          jobId: this.jobId,
          width: this.width,
          height: this.height,
          frameRate: this.frameRate,
          totalFrames: this.totalFrames,
          audioWavPath: this.audioWavPath,
          captionSidecarPath: this.captionSidecarPath,
          captionLanguage: this.captionLanguage,
        });
        if (!args.includes("pipe:0")) {
          throw new Error(
            "TauriFFmpegBackend argv builder must include a `pipe:0` input for the frames",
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
      // The rejection surfaces at the awaiting caller; keep Node/browser
      // quiet if spawn was triggered fire-and-forget from closeAudio.
      this.spawnPromise.catch(() => undefined);
    }
    return this.spawnPromise;
  }

  addVideoFrame(frame: ImageBitmap, timestampSec: number): Promise<void> {
    // Serialize: one invoke in flight = ordering + backpressure. The
    // timestamp needs no transport (ffmpeg's `-r` input rate places the
    // sequential raw frames), so it is accepted and deliberately unused.
    void timestampSec;
    const run = this.frameChain.then(() => this.sendVideoFrame(frame));
    this.frameChain = run.catch(() => undefined);
    return run;
  }

  private async sendVideoFrame(frame: ImageBitmap): Promise<void> {
    try {
      if (this.aborted) throw new Error("Tauri export cancelled");
      if (this.failed) throw this.failureError ?? new Error("Tauri export failed");
      const settings = this.startSettings;
      const project = this.startProject;
      if (!settings || !project) {
        throw new Error("TauriFFmpegBackend not started");
      }
      if (this.audioWavPath && !this.audioClosed && this.audioClosePromise) {
        // ffmpeg opens the WAV on spawn, but Rust stages its writes at
        // `<path>.part` and renames onto `audioWavPath` only on close --
        // and the engine runs the audio task concurrently, so this first
        // frame can easily beat `closeAudio`. Spawning now exits 1 on the
        // missing file (long timelines, where audio outlasts the first
        // frames). Await the close-completed gate instead; frames stay
        // serialized on `frameChain`, so this is the same one-in-flight
        // backpressure as the write ack for later frames. No WAV path
        // (video-only) skips the gate and spawns immediately, as before.
        await this.audioClosePromise;
      }
      await this.ensureSpawned(settings, project);
      if (this.aborted) throw new Error("Tauri export cancelled");
      if (this.failed) throw this.failureError ?? new Error("Tauri export failed");

      const rgba = this.readbackFrame(frame);
      await this.invokeWriteFrame(this.jobId!, new Uint8Array(rgba));
      this.bytesSent += rgba.byteLength;
      this.frameCount += 1;

      if (this.failed) throw this.failureError ?? new Error("Tauri export failed");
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

  addAudioBuffer(buffer: AudioBuffer): Promise<void> {
    // Buffer onto `audioChain`: one queued task per buffer, run in call
    // order, so header/PCM positioned writes never interleave (mirrors
    // `frameChain`). The returned promise still settles with this buffer's
    // write, keeping the caller's backpressure exactly as before.
    const run = this.audioChain.then(() => this.writeAudioBuffer(buffer));
    this.audioChain = run.catch(() => undefined);
    return run;
  }

  private async writeAudioBuffer(buffer: AudioBuffer): Promise<void> {
    if (this.aborted) throw new Error("Tauri export cancelled");
    await this.ensureAudioHeader(buffer);
    const pcm = encodeAudioBufferToPcm16(buffer, this.audioChannelCount);
    await this.writeWavChunkAt(pcm, this.audioDataOffset);
    this.audioDataOffset += pcm.byteLength;
    this.audioFramesWritten += buffer.length;
  }

  async closeAudio(): Promise<void> {
    if (this.aborted) {
      this.rejectAudioCloseGate(new Error("Tauri export cancelled"));
      throw new Error("Tauri export cancelled");
    }
    if (!this.jobId || !this.startSettings || !this.startProject) {
      throw new Error("TauriFFmpegBackend not started");
    }
    if (this.audioWavPath && !this.audioClosed) {
      // Queue behind any buffered PCM writes, then close the WAV writer
      // (`fs.closeWrite` renames `.part` onto `audioWavPath`) BEFORE
      // spawning: the argv builder must see the finished file, as Electron.
      const run = this.audioChain.then(() => this.closeAudioWav());
      this.audioChain = run.catch(() => undefined);
      try {
        await run;
      } catch (error) {
        // Wake a waiting first frame with the audio failure instead of
        // leaving `frameChain` hung on a close that will never complete.
        this.rejectAudioCloseGate(
          error instanceof Error ? error : new Error(String(error)),
        );
        throw error;
      }
      // The WAV now exists under `audioWavPath`: release any first frame
      // gated on it (it dedupes onto the same spawn below).
      this.resolveAudioCloseGate();
    } else if (this.audioClosed) {
      this.resolveAudioCloseGate();
    }
    // Electron launches ffmpeg here (audio-close -> startNativeExportJob);
    // with no WAV path (video-only builder) this is still the spawn point.
    await this.ensureSpawned(this.startSettings, this.startProject);
  }

  /** Settle the WAV-close gate resolved (idempotent; no-op when no gate). */
  private resolveAudioCloseGate(): void {
    const resolve = this.resolveAudioClose;
    this.resolveAudioClose = null;
    this.rejectAudioClose = null;
    resolve?.();
  }

  /** Settle the WAV-close gate rejected (idempotent; no-op when settled). */
  private rejectAudioCloseGate(error: Error): void {
    const reject = this.rejectAudioClose;
    this.resolveAudioClose = null;
    this.rejectAudioClose = null;
    reject?.(error);
  }

  /** Terminal audio task (on `audioChain`): silent pad, final header, close. */
  private async closeAudioWav(): Promise<void> {
    if (this.audioClosed) return;
    await this.ensureAudioHeader();
    if (this.audioFramesWritten === 0) {
      await this.writeSilentAudio();
    }
    await this.writeWavChunkAt(
      buildWavHeader(
        this.audioFramesWritten,
        this.audioChannelCount,
        this.audioSampleRate,
      ),
      0,
    );
    await this.closeAudioWrite();
    this.audioClosed = true;
  }

  async finalize(): Promise<void> {
    if (!this.jobId) throw new Error("TauriFFmpegBackend not started");
    try {
      if (this.aborted) throw new Error("Tauri export cancelled");
      await this.frameChain;
      if (this.failed) throw this.failureError ?? new Error("Tauri export failed");
      if (this.startSettings && this.startProject) {
        // Zero-frame edge: nothing spawned yet, spawn so end/exit are real.
        await this.ensureSpawned(this.startSettings, this.startProject);
      }
      if (this.failed) throw this.failureError ?? new Error("Tauri export failed");
      await this.invokeEndInput(this.jobId);
      const code = await this.exited;
      if (code !== 0) {
        const detail = this.stderrTail.trim();
        throw new Error(
          `ffmpeg exited with code ${code}${detail ? `: ${detail}` : ""}`,
        );
      }
      if (this.frameCount > 0) {
        console.info(
          `[export] tauri frames=${this.frameCount} bytes=${this.bytesSent} ` +
            `ffmpegFrames=${this.lastFrame}`,
        );
      }
    } finally {
      this.cleanupListeners();
      this.releaseReadbackBuffers();
    }
  }

  async abort(): Promise<void> {
    this.aborted = true;
    // Unblock a first frame waiting on the WAV-close gate: after an abort
    // `closeAudio` may never run, and the frame chain must not hang.
    this.rejectAudioCloseGate(new Error("Tauri export cancelled"));
    const jobId = this.jobId;
    try {
      // Only a spawned (or spawning) job has a Rust child to kill; an
      // unspawned abort just flips the flag ensureSpawned checks.
      if (jobId && this.spawnPromise) {
        await this.invokeCancelPipe(jobId).catch((error: unknown) => {
          console.warn("[export] tauri cancel failed", error);
        });
      }
      // Drain queued audio writes (they reject once aborted), then drop
      // the partial WAV instead of leaking the fs writer (.part) handle.
      await this.audioChain;
      const handle = this.audioWriteHandle;
      this.audioWriteHandle = null;
      if (handle !== null) {
        try {
          await window.openreel?.fs.abortWrite(handle);
        } catch {
          // Already closed, or the bridge is gone.
        }
      }
    } finally {
      this.cleanupListeners();
      this.releaseReadbackBuffers();
    }
  }

  // -------------------------------------------------------------------------
  // Bridge calls: `window.openreel.export` pipe methods when the integrator
  // adds them to tauri-bridge, else direct invoke of the Rust command names.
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
      this.options?.onProgress?.(parsed.frame);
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
  // Audio helpers (mirrors NativeFFmpegBackend, minus smart-audio copy)
  // -------------------------------------------------------------------------

  /**
   * One positioned write into the mixdown WAV via the bridge file writer:
   * `fs.openWrite` lazily on the first audio write, then sequential
   * `fs.writeChunk`s. JS-only -- the bridge's export-audio commands have no
   * Rust counterpart, but `fs_open_write`/`fs_write_chunk`/`fs_close_write`
   * do. Callers serialize on `audioChain`; positioned writes make the final
   * header rewrite at offset 0 safe. Never called after close: the
   * `audioClosed` guard stops a late write re-opening (truncating) the WAV.
   */
  private async writeWavChunkAt(
    data: ArrayBuffer,
    position: number,
  ): Promise<void> {
    if (this.aborted) throw new Error("Tauri export cancelled");
    if (this.audioClosed) {
      throw new Error("TauriFFmpegBackend audio already closed");
    }
    if (!this.audioWavPath) {
      throw new Error("TauriFFmpegBackend not started (no audio WAV path)");
    }
    const bridgeFs = window.openreel?.fs;
    if (!bridgeFs) {
      throw new Error(
        "TauriFFmpegBackend: desktop bridge fs unavailable for audio WAV",
      );
    }
    let handle = this.audioWriteHandle;
    if (handle === null) {
      handle = await bridgeFs.openWrite(this.audioWavPath);
      this.audioWriteHandle = handle;
    }
    await bridgeFs.writeChunk(handle, data, position);
  }

  /** `fs.closeWrite`: fsync + rename `.part` onto `audioWavPath`. */
  private async closeAudioWrite(): Promise<void> {
    const handle = this.audioWriteHandle;
    if (handle === null) return;
    this.audioWriteHandle = null;
    await window.openreel!.fs.closeWrite(handle);
  }

  private async ensureAudioHeader(buffer?: AudioBuffer): Promise<void> {
    if (buffer && this.audioFramesWritten === 0) {
      this.audioSampleRate = buffer.sampleRate;
      this.audioChannelCount = Math.max(1, buffer.numberOfChannels);
    }
    if (this.audioHeaderWritten) return;
    if (!this.jobId || !this.audioWavPath) {
      throw new Error("TauriFFmpegBackend not started (no audio WAV path)");
    }
    await this.writeWavChunkAt(
      buildWavHeader(0, this.audioChannelCount, this.audioSampleRate),
      0,
    );
    this.audioHeaderWritten = true;
  }

  private async writeSilentAudio(): Promise<void> {
    if (!this.jobId || !this.audioWavPath) return;
    const totalFrames = Math.max(
      1,
      Math.ceil(this.timelineDurationSec * this.audioSampleRate),
    );
    const maxChunkFrames = Math.max(1, this.audioSampleRate);
    let remaining = totalFrames;
    while (remaining > 0) {
      const frames = Math.min(maxChunkFrames, remaining);
      const silence = new ArrayBuffer(
        frames * this.audioChannelCount * BYTES_PER_SAMPLE,
      );
      await this.writeWavChunkAt(silence, this.audioDataOffset);
      this.audioDataOffset += silence.byteLength;
      this.audioFramesWritten += frames;
      remaining -= frames;
    }
  }

  // -------------------------------------------------------------------------
  // Frame readback (CPU only in this subset; Native adds GPU/YUV/HDR paths)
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
 * Factory for the integrator: a `TauriFFmpegBackend` in a Tauri shell,
 * `null` everywhere else (Electron keeps `NativeFFmpegBackend`, web keeps
 * its own backends). Pass the same `resolveOutputPath` the Electron
 * selection uses, plus an optional argv builder override (omitted = the
 * Rust `export_build_args` default builder; see the file header).
 */
export function createTauriBackendIfTauri(
  resolveOutputPath: () => string,
  buildArgs?: TauriFfmpegArgsBuilder,
  options?: TauriFFmpegBackendOptions,
): TauriFFmpegBackend | null {
  if (!isTauriShell()) return null;
  return new TauriFFmpegBackend(resolveOutputPath, buildArgs, options);
}
