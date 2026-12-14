import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

/* eslint-disable @typescript-eslint/no-explicit-any */

const win = window as unknown as Record<string, any>;

function clearTauriGlobals() {
  delete win.__TAURI__;
  delete win.__TAURI_INTERNALS__;
  delete win.openreel;
}

function setWindowGlobal(name: string, value: unknown) {
  Object.defineProperty(window, name, { value, configurable: true, writable: true });
}

async function loadBridgeModule() {
  vi.resetModules();
  return import("./tauri-bridge");
}

/** Installs the fake Tauri global before importing the bridge, per its contract. */
async function loadBridgeWithInvoke(invoke: ReturnType<typeof vi.fn>) {
  setWindowGlobal("__TAURI__", { core: { invoke } });
  return loadBridgeModule();
}

beforeEach(() => {
  clearTauriGlobals();
  vi.resetModules();
});

afterEach(() => {
  clearTauriGlobals();
  vi.resetModules();
  vi.restoreAllMocks();
});

describe("installTauriBridge", () => {
  it("returns false and leaves window.openreel untouched when no __TAURI__ globals are present", async () => {
    const { installTauriBridge } = await loadBridgeModule();

    expect(installTauriBridge()).toBe(false);
    expect(win.openreel).toBeUndefined();
  });

  it("returns false and does not clobber an existing Electron openreel bridge", async () => {
    const invoke = vi.fn().mockResolvedValue(undefined);
    const electronBridge = { platform: "desktop", marker: "electron" };
    setWindowGlobal("openreel", electronBridge);
    setWindowGlobal("__TAURI__", { core: { invoke } });

    const { installTauriBridge } = await loadBridgeModule();

    expect(installTauriBridge()).toBe(false);
    expect(win.openreel).toBe(electronBridge);
    expect(invoke).not.toHaveBeenCalled();
  });

  it("installs a desktop bridge flagged __tauri when __TAURI__.core.invoke is available", async () => {
    const invoke = vi.fn().mockResolvedValue(undefined);
    const { installTauriBridge } = await loadBridgeWithInvoke(invoke);

    expect(installTauriBridge()).toBe(true);
    expect(win.openreel).toMatchObject({ platform: "desktop", __tauri: true });
    expect(typeof win.openreel.aurora.probe).toBe("function");
    expect(typeof win.openreel.ingest.enqueueProxies).toBe("function");
    expect(invoke).not.toHaveBeenCalled();

    // Already installed by us: a second call is a no-op reporting success.
    const installed = win.openreel;
    expect(installTauriBridge()).toBe(true);
    expect(win.openreel).toBe(installed);
  });

  describe("aurora.probe", () => {
    it("resolves with the aurora_probe invoke result", async () => {
      const probeResult = { available: true };
      const invoke = vi.fn().mockResolvedValue(probeResult);
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      await expect(win.openreel.aurora.probe()).resolves.toBe(probeResult);
      expect(invoke).toHaveBeenCalledTimes(1);
      expect(invoke).toHaveBeenCalledWith("aurora_probe", {});
    });

    it("falls back to { available: false } when invoke rejects", async () => {
      const invoke = vi.fn().mockRejectedValue(new Error("no aurora on this platform"));
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      await expect(win.openreel.aurora.probe()).resolves.toEqual({
        available: false,
        reason: "unsupported-platform",
      });
      expect(invoke).toHaveBeenCalledWith("aurora_probe", {});
    });
  });

  describe("aurora.startSequenceSession", () => {
    it("resolves with the aurora_start_sequence_session invoke result", async () => {
      const startResult = { sessionId: "aurora-export-test" };
      const invoke = vi.fn().mockResolvedValue(startResult);
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      const args = { sessionId: "aurora-export-test", frameRate: 30, durationSeconds: 2 };
      await expect(win.openreel.aurora.startSequenceSession(args)).resolves.toBe(startResult);
      expect(invoke).toHaveBeenCalledWith("aurora_start_sequence_session", args);
    });

    it("normalizes the structured AuroraUnavailable rejection to an Error carrying message/code/reason", async () => {
      const message =
        "Aurora native renderer unavailable (unsupported-platform): the Tauri bundle does not ship it; use the JavaScript fallback renderer";
      const invoke = vi.fn().mockRejectedValue({
        available: false,
        code: "aurora_unavailable",
        reason: "unsupported-platform",
        message,
      });
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      const error = await win.openreel.aurora.startSequenceSession({ sessionId: "s1" }).catch((e: unknown) => e);

      // Electron parity: callers (render-queue-runner) read
      // `error instanceof Error ? error.message : "Render job failed."`, so
      // the plain-object rejection must surface as an Error with the real
      // message instead of collapsing to the generic failure.
      expect(error).toBeInstanceOf(Error);
      expect((error as Error).message).toBe(message);
      expect(error).toMatchObject({
        code: "aurora_unavailable",
        reason: "unsupported-platform",
        available: false,
      });
    });

    it("propagates non-aurora_unavailable errors unchanged", async () => {
      const failure = new Error("disk exploded");
      const invoke = vi.fn().mockRejectedValue(failure);
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      await expect(win.openreel.aurora.startSequenceSession({ sessionId: "s1" })).rejects.toBe(failure);
    });
  });

  describe("plughost.render (T472 silent-dry guard)", () => {
    const renderArgs = {
      jobId: "job-1",
      pluginId: "vst3:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
      values: { "0": 1 },
      automation: { "0": [[0, 1]] },
      channels: [Float32Array.from([0.25, -0.5])],
      sampleRate: 48000,
    };

    it("nests the flat Electron args under `request` and sends channels as number[] for Vec<Vec<f32>>", async () => {
      const invoke = vi.fn().mockResolvedValue({
        available: true,
        ok: true,
        channels: [[0.5, -0.25]],
        latencySamples: 3,
      });
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      const outcome = await win.openreel.plughost.render(renderArgs);

      expect(invoke).toHaveBeenCalledWith("plughost_render", {
        request: {
          pluginId: renderArgs.pluginId,
          values: renderArgs.values,
          automation: renderArgs.automation,
          channels: [[0.25, -0.5]],
          sampleRate: 48000,
          jobId: "job-1",
        },
        jobId: "job-1",
      });
      // Rust success maps onto the Electron outcome the web backend reads:
      // ok + result{channels: Float32Array[], latencySamples}.
      expect(outcome.ok).toBe(true);
      expect(outcome.result.latencySamples).toBe(3);
      expect(outcome.result.channels).toHaveLength(1);
      expect(outcome.result.channels[0]).toBeInstanceOf(Float32Array);
      expect(Array.from(outcome.result.channels[0])).toEqual([0.5, -0.25]);
    });

    it("maps a missing helper to ok:false kind:unavailable with NO result (dry echo stripped, never success-with-dry)", async () => {
      const invoke = vi.fn().mockResolvedValue({
        available: false,
        ok: false,
        kind: "unavailable",
        error: "unavailable",
        message: "no plugin helper is available in this build",
        channels: [[0.25, -0.5]], // Rust's dry echo on failure
        latencySamples: 0,
      });
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      const outcome: any = await win.openreel.plughost.render(renderArgs);

      expect(outcome).toEqual({
        ok: false,
        kind: "unavailable",
        message: "no plugin helper is available in this build",
      });
      expect(outcome).not.toHaveProperty("result");
      expect(outcome).not.toHaveProperty("channels");
    });

    it("maps helper failures to ok:false kind:failed with NO result, and propagates invoke rejections raw", async () => {
      const invoke = vi.fn().mockResolvedValue({
        available: false,
        ok: false,
        kind: "failed",
        error: "crash",
        message: "the plugin helper exited while answering \"block\"",
        channels: [[0.25, -0.5]],
        latencySamples: 0,
      });
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      const outcome: any = await win.openreel.plughost.render(renderArgs);
      expect(outcome).toEqual({
        ok: false,
        kind: "failed",
        message: "the plugin helper exited while answering \"block\"",
      });
      expect(outcome).not.toHaveProperty("result");

      // A broken invoke (command missing / bad args) must stay a loud
      // rejection for the cache's failure path, not soften into a
      // bypass outcome carrying dry audio.
      const failure = new Error("missing required key request");
      invoke.mockRejectedValueOnce(failure);
      await expect(win.openreel.plughost.render(renderArgs)).rejects.toBe(failure);
    });
  });

  describe("invokeOrUnavailable ingest proxy methods", () => {
    it("throws a structured unavailable error when the command is not found", async () => {
      const invoke = vi.fn().mockRejectedValue("Command 'ingest_proxy_enqueue' not found");
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      const args = { projectId: "project-1", paths: ["/tmp/clip.mp4"] };
      const error = await win.openreel.ingest.enqueueProxies(args).catch((e: unknown) => e);

      expect(error).toBeInstanceOf(Error);
      expect((error as Error).message).toBe("unavailable: ingest_proxy_enqueue");
      expect(error).toMatchObject({ kind: "unavailable", command: "ingest_proxy_enqueue" });
      expect(invoke).toHaveBeenCalledWith("ingest_proxy_enqueue", args);
    });

    it("propagates other errors unchanged", async () => {
      const failure = new Error("disk exploded");
      const invoke = vi.fn().mockRejectedValue(failure);
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      await expect(win.openreel.ingest.enqueueProxies({ projectId: "project-1" })).rejects.toBe(failure);
      expect(invoke).toHaveBeenCalledWith("ingest_proxy_enqueue", { projectId: "project-1" });
    });
  });

  describe("mcp.placeOutput (T257 move/move_ dual-send)", () => {
    it("sends both `move` and the `move_` alias for the Rust move_ parameter", async () => {
      const placed = { ok: true, path: "/out/clip.mp4", sizeBytes: 5, sha256: "abc" };
      const invoke = vi.fn().mockResolvedValue(placed);
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      await expect(
        win.openreel.mcp.placeOutput({ from: "/tmp/openreel-export-x.mp4", to: "/out/clip.mp4", overwrite: true, move: true }),
      ).resolves.toBe(placed);
      expect(invoke).toHaveBeenCalledWith("mcp_files_place_output", {
        from: "/tmp/openreel-export-x.mp4",
        to: "/out/clip.mp4",
        overwrite: true,
        move: true,
        move_: true,
      });
    });

    it("leaves both keys undefined when move is omitted (Rust Option None)", async () => {
      const invoke = vi.fn().mockResolvedValue({ ok: true, path: "/tmp/openreel-export-x.mp4", sizeBytes: 5, sha256: "abc" });
      const { installTauriBridge } = await loadBridgeWithInvoke(invoke);
      expect(installTauriBridge()).toBe(true);

      await win.openreel.mcp.placeOutput({ from: "/tmp/openreel-export-x.mp4" });
      const sent = invoke.mock.calls[0][1];
      expect(sent.from).toBe("/tmp/openreel-export-x.mp4");
      expect(sent.move).toBeUndefined();
      expect(sent.move_).toBeUndefined();
    });
  });
});
