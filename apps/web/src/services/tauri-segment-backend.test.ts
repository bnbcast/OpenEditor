import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  createTauriSegmentBackendIfTauri,
  TauriSegmentBackend,
  tauriSegmentFileName,
  tauriSegmentOutputPath,
} from "./tauri-segment-backend";

/* eslint-disable @typescript-eslint/no-explicit-any */

const win = window as unknown as Record<string, any>;

function clearGlobals() {
  delete win.__TAURI__;
  delete win.__TAURI_INTERNALS__;
  delete win.openreel;
}

function setGlobal(name: string, value: unknown) {
  Object.defineProperty(window, name, { value, configurable: true, writable: true });
}

interface Harness {
  invoke: ReturnType<typeof vi.fn>;
  init: ReturnType<typeof vi.fn>;
  next: ReturnType<typeof vi.fn>;
  startPipe: ReturnType<typeof vi.fn>;
  writeFrame: ReturnType<typeof vi.fn>;
  endInput: ReturnType<typeof vi.fn>;
  cancelPipe: ReturnType<typeof vi.fn>;
  listeners: Map<string, (value: unknown) => void>;
  emitStderr(jobId: string, text: string): void;
  emitExit(jobId: string, code: number): void;
}

/** Minimal OffscreenCanvas: jsdom has none, the backend only needs 2D readback. */
function installOffscreenCanvas() {
  class FakeOffscreenCanvas {
    width: number;
    height: number;
    constructor(width: number, height: number) {
      this.width = width;
      this.height = height;
    }
    getContext() {
      return {
        clearRect() {},
        drawImage() {},
        getImageData: (_x: number, _y: number, w: number, h: number) => ({
          data: new Uint8ClampedArray(w * h * 4),
        }),
      };
    }
  }
  (globalThis as any).OffscreenCanvas = FakeOffscreenCanvas;
}

function installHarness(opts?: {
  segmentDir?: string;
  prores?: boolean;
  nextResult?: unknown;
}): Harness {
  const listeners = new Map<string, (value: unknown) => void>();
  const invoke = vi.fn(async (cmd: string, args: any) => {
    if (cmd === "export_build_args") {
      const ctx = args.ctx;
      return ["-y", "-f", "rawvideo", "-i", "pipe:0", "-progress", "pipe:2", ctx.outputPath];
    }
    if (cmd === "export_segments_complete_segment") {
      return undefined;
    }
    throw new Error(`unexpected invoke ${cmd}`);
  });
  const init = vi.fn(async () => ({
    sessionId: "sess-1",
    jobId: "queue-job-1",
    settings: {},
    totalFrames: 900,
    frameRate: 30,
    segmentDir: opts?.segmentDir ?? "/data/segment-sessions/sess-1",
    audioWavPath: "/data/segment-sessions/sess-1/audio.wav",
    prores: opts?.prores ?? false,
  }));
  const next = vi.fn(async () => opts?.nextResult ?? null);
  const startPipe = vi.fn(async () => undefined);
  const writeFrame = vi.fn(async () => undefined);
  const cancelPipe = vi.fn(async () => undefined);
  let harnessRef: Harness;
  const endInput = vi.fn(async () => {
    harnessRef.emitStderr("tauri-segment-sess-1-2", "frame=3\nprogress=end\n");
    harnessRef.emitStderr("tauri-segment-sess-1-1", "frame=2\nprogress=end\n");
  });
  harnessRef = {
    invoke: invoke as any,
    init: init as any,
    next: next as any,
    startPipe: startPipe as any,
    writeFrame: writeFrame as any,
    endInput: endInput as any,
    cancelPipe: cancelPipe as any,
    listeners,
    emitStderr(jobId, text) {
      listeners.get(`ffmpeg://${jobId}/stderr`)?.(text);
    },
    emitExit(jobId, code) {
      listeners.get(`ffmpeg://${jobId}/exit`)?.(code);
    },
  };
  setGlobal("__TAURI__", {
    core: { invoke },
    event: {
      listen: vi.fn(async (event: string, cb: (value: unknown) => void) => {
        listeners.set(event, cb);
        return () => listeners.delete(event);
      }),
    },
  });
  setGlobal("openreel", {
    platform: "desktop",
    __tauri: true,
    exportSegments: { init, next },
    export: { startPipe, writeFrame, endInput, cancelPipe },
  });
  return harnessRef;
}

function settings(overrides?: Record<string, any>) {
  return {
    width: 4,
    height: 2,
    frameRate: 30,
    hdr: "none",
    codec: "h264",
    format: "mp4",
    audioSettings: { sampleRate: 48000, channels: 2 },
    segmentWindow: { startFrame: 60, endFrame: 63, role: "video" },
    ...overrides,
  } as any;
}

function project() {
  return {
    timeline: { duration: 30 },
    settings: {},
  } as any;
}

function frame() {
  return { width: 4, height: 2, close: vi.fn() } as any;
}

beforeEach(() => {
  clearGlobals();
  installOffscreenCanvas();
});

afterEach(() => {
  clearGlobals();
  vi.restoreAllMocks();
});

describe("segment file naming (T42 Session::segment_path mirror)", () => {
  it("zero-pads the index and picks ts/mov", () => {
    expect(tauriSegmentFileName(2, false)).toBe("segment-0002.ts");
    expect(tauriSegmentFileName(2, true)).toBe("segment-0002.mov");
    expect(tauriSegmentFileName(12345, false)).toBe("segment-12345.ts");
  });

  it("joins under the session dir regardless of trailing separator", () => {
    expect(tauriSegmentOutputPath("/sess/", 0, false)).toBe("/sess/segment-0000.ts");
    expect(tauriSegmentOutputPath("C:\\sess\\", 1, false)).toBe("C:\\sess/segment-0001.ts");
  });
});

describe("createTauriSegmentBackendIfTauri", () => {
  it("returns null off-Tauri", () => {
    expect(createTauriSegmentBackendIfTauri(() => "segment", { sessionId: "sess-1", index: 0 })).toBeNull();
  });

  it("returns a backend in a Tauri shell", () => {
    installHarness();
    const backend = createTauriSegmentBackendIfTauri(() => "segment", { sessionId: "sess-1", index: 2 });
    expect(backend).toBeInstanceOf(TauriSegmentBackend);
    expect((backend as unknown as TauriSegmentBackend).getSegmentOutputPath()).toBeNull();
  });
});

describe("TauriSegmentBackend worker mode", () => {
  it("inits (no second next), builds segment args, spawns the pipe job and encodes the segment file", async () => {
    const h = installHarness();
    const backend = new TauriSegmentBackend(() => "segment", { sessionId: "sess-1", index: 2 });

    await backend.start(settings(), project());

    expect(h.init).toHaveBeenCalledWith("sess-1");
    expect(h.next).not.toHaveBeenCalled();
    expect(backend.getSegmentOutputPath()).toBe("/data/segment-sessions/sess-1/segment-0002.ts");

    // Spawn (argv build + pipe start) is deferred to the first frame.
    for (let i = 0; i < 3; i++) {
      const f = frame();
      await backend.addVideoFrame(f, i / 30);
      expect(f.close).toHaveBeenCalled();
    }
    expect(h.writeFrame).toHaveBeenCalledTimes(3);
    expect(backend.getBytesWritten()).toBe(3 * 4 * 2 * 4);

    const buildCall = h.invoke.mock.calls.find(([cmd]) => cmd === "export_build_args");
    expect(buildCall).toBeDefined();
    const ctx = buildCall![1].ctx;
    expect(ctx.outputPath).toBe("/data/segment-sessions/sess-1/segment-0002.ts");
    expect(ctx.segment).toEqual({ sessionId: "sess-1", index: 2, startFrame: 60, endFrame: 63 });
    expect(ctx.totalFrames).toBe(3);
    expect(ctx.audioWavPath).toBeUndefined();
    expect(ctx.jobId).toBe("tauri-segment-sess-1-2");

    expect(h.startPipe).toHaveBeenCalledTimes(1);
    expect(h.startPipe.mock.calls[0][0]).toBe("tauri-segment-sess-1-2");
    expect(h.startPipe.mock.calls[0][1]).toContain("pipe:0");

    const done = backend.finalize();
    h.emitExit("tauri-segment-sess-1-2", 0);
    await done;
    expect(h.endInput).toHaveBeenCalledWith("tauri-segment-sess-1-2");
    expect(backend.getFramesWritten()).toBe(3);
  });

  it("rejects audio buffers after spawn (the session WAV belongs to SegmentAudioBackend)", async () => {
    installHarness();
    const backend = new TauriSegmentBackend(() => "segment", { sessionId: "sess-1", index: 2 });
    await backend.start(settings(), project());
    // The first frame spawns ffmpeg; audio arriving after spawn cannot
    // reach the argv (pre-spawn direct-caller audio is staged instead).
    await backend.addVideoFrame(frame(), 0);
    await expect(backend.addAudioBuffer({} as AudioBuffer)).rejects.toThrow(/SegmentAudioBackend/);
  });

  it("fails finalize when ffmpeg reports the wrong frame count", async () => {
    const h = installHarness();
    (h.endInput as any).mockImplementation(async () => {
      h.emitStderr("tauri-segment-sess-1-2", "frame=2\nprogress=end\n");
    });
    const backend = new TauriSegmentBackend(() => "segment", { sessionId: "sess-1", index: 2 });
    await backend.start(settings(), project());
    await backend.addVideoFrame(frame(), 0);
    const done = backend.finalize();
    h.emitExit("tauri-segment-sess-1-2", 0);
    await expect(done).rejects.toThrow("holds 2 of 3 frames");
  });
});

describe("TauriSegmentBackend pull mode", () => {
  it("pulls its range via next when constructed with only a sessionId", async () => {
    const h = installHarness({
      nextResult: { index: 1, startFrame: 30, endFrame: 32 },
    });
    const backend = new TauriSegmentBackend(() => "segment", { sessionId: "sess-1" });
    const noWindow = settings({ segmentWindow: undefined });

    await backend.start(noWindow, project());

    expect(h.next).toHaveBeenCalledWith("sess-1");
    expect(backend.getSegmentOutputPath()).toBe("/data/segment-sessions/sess-1/segment-0001.ts");
    // Spawn (argv build + pipe start) is deferred to the first frame.
    await backend.addVideoFrame(frame(), 0);
    const ctx = h.invoke.mock.calls.find(([cmd]) => cmd === "export_build_args")![1].ctx;
    expect(ctx.segment).toEqual({ sessionId: "sess-1", index: 1, startFrame: 30, endFrame: 32 });
    expect(h.startPipe.mock.calls[0][0]).toBe("tauri-segment-sess-1-1");
  });

  it("throws when the session has no segment left to pull", async () => {
    installHarness({ nextResult: null });
    const backend = new TauriSegmentBackend(() => "segment", { sessionId: "sess-1" });
    await expect(
      backend.start(settings({ segmentWindow: undefined }), project()),
    ).rejects.toThrow(/No segment left/);
  });
});

describe("TauriSegmentBackend guards", () => {
  it("rejects the audio role and a descriptor/window range mismatch", async () => {
    installHarness();
    const audioBackend = new TauriSegmentBackend(() => "segment", { sessionId: "sess-1", index: 0 });
    await expect(
      audioBackend.start(
        settings({ segmentWindow: { startFrame: 0, endFrame: 0, role: "audio" } }),
        project(),
      ),
    ).rejects.toThrow(/audio role/);

    const mismatched = new TauriSegmentBackend(() => "segment", {
      sessionId: "sess-1",
      index: 2,
      startFrame: 0,
      endFrame: 999,
    });
    await expect(mismatched.start(settings(), project())).rejects.toThrow(/disagrees/);
  });

  it("names the missing segmentDir when the shell predates the T81 init fields", async () => {
    const h = installHarness();
    (h.init as any).mockResolvedValue({ sessionId: "sess-1", jobId: "queue-job-1", settings: {} });
    const backend = new TauriSegmentBackend(() => "segment", { sessionId: "sess-1", index: 2 });
    await expect(backend.start(settings(), project())).rejects.toThrow(/segmentDir/);
  });
});
