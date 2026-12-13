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
});
