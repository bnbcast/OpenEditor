import { afterEach, describe, expect, it, vi } from "vitest";
import type { Project, VideoExportSettings } from "@openreel/core";
import {
  TauriFFmpegBackend,
  type TauriFfmpegArgsBuilder,
  type TauriFfmpegArgsContext,
} from "./tauri-export-backend";

/* eslint-disable @typescript-eslint/no-explicit-any */

// Minimal bridge mock, following the sibling backend tests
// (`native-smart-render.test.ts`): `window.openreel.fs` for the mixdown WAV
// staging writes, `window.openreel.export` pipe methods for the ffmpeg
// spawn/frame writes the backend prefers over direct invoke. jsdom provides
// the `OffscreenCanvas` readback mock (src/test/setup.ts).
interface BridgeMock {
  order: string[];
  contexts: TauriFfmpegArgsContext[];
  buildArgs: TauriFfmpegArgsBuilder;
  tempFilePath: ReturnType<typeof vi.fn>;
  closeWrite: ReturnType<typeof vi.fn>;
  startPipe: ReturnType<typeof vi.fn>;
  writeFrame: ReturnType<typeof vi.fn>;
}

function installBridge(
  over: { tempFilePath?: ReturnType<typeof vi.fn> } = {},
): BridgeMock {
  const order: string[] = [];
  const contexts: TauriFfmpegArgsContext[] = [];
  const tempFilePath =
    over.tempFilePath ??
    vi.fn(async (ext: string) => `/tmp/mixdown.${ext}`);
  const closeWrite = vi.fn(async () => {
    order.push("closeWrite");
  });
  const startPipe = vi.fn(async () => {
    order.push("startPipe");
  });
  const writeFrame = vi.fn(async () => {
    order.push("writeFrame");
  });
  const buildArgs: TauriFfmpegArgsBuilder = vi.fn(async (ctx) => {
    order.push("buildArgs");
    contexts.push(ctx);
    return ["-f", "rawvideo", "-i", "pipe:0", "-progress", "pipe:2", ctx.outputPath];
  });

  (window as unknown as { openreel: unknown }).openreel = {
    __tauri: true,
    fs: {
      tempFilePath,
      openWrite: vi.fn(async () => "h1"),
      writeChunk: vi.fn(async () => undefined),
      closeWrite,
      abortWrite: vi.fn(async () => undefined),
      writeFile: vi.fn(async () => undefined),
    },
    export: {
      startPipe,
      writeFrame,
      endInput: vi.fn(async () => undefined),
      cancelPipe: vi.fn(async () => undefined),
    },
  };
  (window as unknown as { __TAURI__: unknown }).__TAURI__ = {
    core: { invoke: vi.fn(async () => undefined) },
    event: { listen: vi.fn(async () => () => undefined) },
  };
  return {
    order,
    contexts,
    buildArgs,
    tempFilePath: tempFilePath as any,
    closeWrite: closeWrite as any,
    startPipe: startPipe as any,
    writeFrame: writeFrame as any,
  };
}

const settings = (
  over: Partial<VideoExportSettings> = {},
): VideoExportSettings =>
  ({
    format: "mp4",
    codec: "h264",
    width: 2,
    height: 2,
    frameRate: 30,
    quality: 80,
    keyframeInterval: 60,
    bitrate: 8000,
    audioSettings: {
      format: "aac",
      sampleRate: 48000,
      channels: 2,
      bitrate: 192,
      bitDepth: 16,
    },
    ...over,
  }) as unknown as VideoExportSettings;

const project = {
  settings: { workingColorSpace: "rec709" },
  timeline: { duration: 1 },
} as unknown as Project;

const fakeFrame = () =>
  ({ close: vi.fn() }) as unknown as ImageBitmap & { close: ReturnType<typeof vi.fn> };

const tick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

describe("TauriFFmpegBackend deferred spawn", () => {
  afterEach(() => {
    delete (window as unknown as { openreel?: unknown }).openreel;
    delete (window as unknown as { __TAURI__?: unknown }).__TAURI__;
    vi.restoreAllMocks();
  });

  it("does not spawn ffmpeg on the first frame until the audio WAV is closed", async () => {
    const bridge = installBridge();
    const backend = new TauriFFmpegBackend(() => "/tmp/out.mp4", bridge.buildArgs);
    await backend.start(settings(), project);

    // The engine runs audio concurrently, so the first frame arrives
    // before `closeAudio` -- Rust has only the staged `<path>.part` then.
    const frame = fakeFrame();
    let settled = false;
    const framePromise = backend.addVideoFrame(frame, 0);
    void framePromise.then(
      () => {
        settled = true;
      },
      () => {
        settled = true;
      },
    );
    await tick();
    await tick();

    expect(settled).toBe(false);
    expect(bridge.buildArgs).not.toHaveBeenCalled();
    expect(bridge.startPipe).not.toHaveBeenCalled();
    expect(bridge.order).not.toContain("closeWrite");

    await backend.closeAudio();
    await expect(framePromise).resolves.toBeUndefined();

    expect(bridge.contexts[0]?.audioWavPath).toBe("/tmp/mixdown.wav");
    expect(bridge.order.indexOf("closeWrite")).toBeGreaterThanOrEqual(0);
    expect(bridge.order.indexOf("closeWrite")).toBeLessThan(
      bridge.order.indexOf("startPipe"),
    );
    expect(bridge.order.indexOf("startPipe")).toBeLessThan(
      bridge.order.indexOf("writeFrame"),
    );
    expect(frame.close).toHaveBeenCalledTimes(1);
  });

  it("throws at start when fs.tempFilePath for the mixdown WAV fails", async () => {
    const bridge = installBridge({
      tempFilePath: vi.fn(async () => {
        throw new Error("disk full");
      }) as any,
    });
    const backend = new TauriFFmpegBackend(() => "/tmp/out.mp4", bridge.buildArgs);

    await expect(backend.start(settings(), project)).rejects.toThrow(
      /mixdown WAV temp path \(fs\.tempFilePath\): disk full/,
    );
    expect(bridge.buildArgs).not.toHaveBeenCalled();
    expect(bridge.startPipe).not.toHaveBeenCalled();
  });

  it("throws at start when fs.tempFilePath returns no WAV path", async () => {
    const bridge = installBridge({
      tempFilePath: vi.fn(async () => undefined) as any,
    });
    const backend = new TauriFFmpegBackend(() => "/tmp/out.mp4", bridge.buildArgs);

    await expect(backend.start(settings(), project)).rejects.toThrow(
      /returned no temp path, so a silent timeline would export video-only/,
    );
    expect(bridge.buildArgs).not.toHaveBeenCalled();
    expect(bridge.startPipe).not.toHaveBeenCalled();
  });

  it("spawns immediately on the first frame for a video-only segment (no WAV)", async () => {
    const bridge = installBridge();
    const backend = new TauriFFmpegBackend(() => "/tmp/out.mp4", bridge.buildArgs);
    await backend.start(
      settings({ segmentWindow: { startFrame: 0, endFrame: 30, role: "video" } }),
      project,
    );

    // No `closeAudio` is ever called for a video role; the frame must not
    // wait on a WAV close that cannot happen.
    const framePromise = backend.addVideoFrame(fakeFrame(), 0);
    await expect(framePromise).resolves.toBeUndefined();

    expect(bridge.startPipe).toHaveBeenCalledTimes(1);
    expect(bridge.contexts[0]?.audioWavPath).toBeUndefined();
    expect(bridge.tempFilePath).not.toHaveBeenCalled();
    expect(bridge.closeWrite).not.toHaveBeenCalled();
  });
});
