import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from "vitest";
import { installTauriAudioWarm, silentWavDataUri } from "./tauri-audio-warm";

/* eslint-disable @typescript-eslint/no-explicit-any */

const win = window as unknown as Record<string, any>;

let playMock: Mock<[], Promise<void>>;
let uninstall: (() => void) | undefined;

function gesture(type: "pointerdown" | "keydown") {
  window.dispatchEvent(new window.Event(type, { bubbles: true, cancelable: true }));
}

async function flushMicrotasks() {
  // Drain a full macrotask turn, not just two microtask ticks: the mock
  // layer adds hops between play() rejecting and the prod .catch running,
  // so resuming after two awaits can dispatch the next gesture while
  // `attempting` is still true (and it is ignored as a concurrent attempt).
  // Real user gestures are separate tasks, so microtasks always drain
  // between them; a timer turn reproduces that here.
  await new Promise<void>((resolve) => setTimeout(resolve, 0));
}

beforeEach(() => {
  playMock = vi.fn<[], Promise<void>>().mockResolvedValue(undefined);
  vi.spyOn(window.HTMLMediaElement.prototype, "play").mockImplementation(playMock);
  uninstall = undefined;
});

afterEach(() => {
  uninstall?.();
  uninstall = undefined;
  delete win.openreel;
  document.querySelectorAll("audio").forEach((node) => node.remove());
  vi.restoreAllMocks();
});

describe("silentWavDataUri", () => {
  it("is a valid 8 kHz 16-bit mono WAV of silence", () => {
    const uri = silentWavDataUri();
    expect(uri).toMatch(/^data:audio\/wav;base64,/);
    const bytes = Uint8Array.from(atob(uri.split(",")[1]), (c) => c.charCodeAt(0));
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const ascii = (offset: number, length: number) =>
      Array.from(bytes.subarray(offset, offset + length), (b) => String.fromCharCode(b)).join("");
    expect(ascii(0, 4)).toBe("RIFF");
    expect(ascii(8, 4)).toBe("WAVE");
    expect(view.getUint16(20, true)).toBe(1); // PCM
    expect(view.getUint16(22, true)).toBe(1); // mono
    expect(view.getUint32(24, true)).toBe(8_000);
    expect(view.getUint16(34, true)).toBe(16);
    expect(ascii(36, 4)).toBe("data");
    const dataBytes = view.getUint32(40, true);
    expect(dataBytes).toBeGreaterThan(0);
    expect(bytes.subarray(44, 44 + dataBytes).every((b) => b === 0)).toBe(true);
    // Cached: the same string on every call.
    expect(silentWavDataUri()).toBe(uri);
  });
});

describe("installTauriAudioWarm", () => {
  it("is a no-op without the __tauri bridge (web/Electron path untouched)", () => {
    uninstall = installTauriAudioWarm();
    gesture("pointerdown");
    gesture("keydown");
    expect(playMock).not.toHaveBeenCalled();
    expect(document.querySelector("audio")).toBeNull();
  });

  it("plays the silent WAV once, hidden at low volume, on the first gesture", async () => {
    win.openreel = { __tauri: true };
    uninstall = installTauriAudioWarm();

    // Installing again is a no-op whose cleanup must not disarm the first.
    const second = installTauriAudioWarm();
    second();

    gesture("pointerdown");
    await flushMicrotasks();
    expect(playMock).toHaveBeenCalledTimes(1);

    const audio = document.querySelector("audio");
    expect(audio).not.toBeNull();
    expect(audio?.getAttribute("src")).toBe(silentWavDataUri());
    expect(audio?.getAttribute("aria-hidden")).toBe("true");
    expect((audio as HTMLAudioElement).tabIndex).toBe(-1);
    expect((audio as HTMLAudioElement).volume).toBe(0.01);

    // Later gestures do not replay.
    gesture("keydown");
    gesture("pointerdown");
    await flushMicrotasks();
    expect(playMock).toHaveBeenCalledTimes(1);

    // Uninstall removes the element.
    uninstall();
    uninstall = undefined;
    expect(document.querySelector("audio")).toBeNull();
  });

  it("stays armed after a refused play and retries on the next gesture", async () => {
    win.openreel = { __tauri: true };
    playMock.mockRejectedValueOnce(new Error("NotAllowedError"));
    uninstall = installTauriAudioWarm();

    gesture("pointerdown");
    await flushMicrotasks();
    gesture("keydown");
    await flushMicrotasks();

    expect(playMock).toHaveBeenCalledTimes(2);
    expect(document.querySelectorAll("audio")).toHaveLength(1);
  });

  it("does nothing when uninstalled before any gesture", async () => {
    win.openreel = { __tauri: true };
    uninstall = installTauriAudioWarm();
    uninstall();
    uninstall = undefined;

    gesture("pointerdown");
    await flushMicrotasks();
    expect(playMock).not.toHaveBeenCalled();
    expect(document.querySelector("audio")).toBeNull();
  });
});
