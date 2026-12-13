import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { usePhoneEditor } from "./usePhoneEditor";

// Simulate a viewport and evaluate the real media queries against it, so the
// <=600px / <=500px breakpoints are exercised rather than string-matched.
let width = 390;
let height = 844;
let coarse = true;
let hoverNone = true;
const listeners = new Set<() => void>();

function matchesQuery(query: string): boolean {
  const landscape = width > height;
  return query.split(",").some((part) => {
    const features = [...part.matchAll(/\(([^)]+)\)/g)].map((m) => m[1].trim());
    return features.length > 0 && features.every((feature) => {
      const [name, value] = feature.split(":").map((s) => s.trim());
      if (name === "max-width") return width <= Number.parseInt(value, 10);
      if (name === "max-height") return height <= Number.parseInt(value, 10);
      if (name === "orientation") return value === "landscape" ? landscape : !landscape;
      if (name === "hover") return value === "none" ? hoverNone : !hoverNone;
      if (name === "pointer") return value === "coarse" ? coarse : !coarse;
      return false;
    });
  });
}

function setViewport(nextWidth: number, nextHeight: number): void {
  act(() => {
    width = nextWidth;
    height = nextHeight;
    for (const listener of listeners) listener();
  });
}

const originalCapacitorDescriptor = Object.getOwnPropertyDescriptor(window, "Capacitor");

function setNativePlatform(platform: "android" | "ios" | "web" | null): void {
  if (platform === null) {
    Reflect.deleteProperty(window, "Capacitor");
    return;
  }
  Object.defineProperty(window, "Capacitor", {
    configurable: true,
    value: { getPlatform: () => platform },
  });
}

function setUserAgent(userAgent: string): void {
  vi.spyOn(window.navigator, "userAgent", "get").mockReturnValue(userAgent);
}

const ANDROID_UA = "Mozilla/5.0 (Linux; Android 14; Pixel) AppleWebKit/537.36 Mobile Safari/537.36";
const DESKTOP_UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120 Safari/537.36";

beforeEach(() => {
  width = 390;
  height = 844;
  coarse = true;
  hoverNone = true;
  listeners.clear();
  vi.spyOn(window, "matchMedia").mockImplementation((query: string) => ({
    matches: matchesQuery(query),
    media: query,
    onchange: null,
    addEventListener: (_type: string, listener: unknown) => listeners.add(listener as () => void),
    removeEventListener: (_type: string, listener: unknown) => listeners.delete(listener as () => void),
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => true,
  }) as unknown as MediaQueryList);
  delete (window as { openreel?: unknown }).openreel;
});

afterEach(() => {
  if (originalCapacitorDescriptor) {
    Object.defineProperty(window, "Capacitor", originalCapacitorDescriptor);
  } else {
    Reflect.deleteProperty(window, "Capacitor");
  }
  delete (window as { openreel?: unknown }).openreel;
  listeners.clear();
  vi.restoreAllMocks();
});

describe("usePhoneEditor on native (Capacitor)", () => {
  it("uses the phone shell on a large portrait tablet/foldable (>600px)", () => {
    setNativePlatform("android");
    setUserAgent(ANDROID_UA);
    setViewport(800, 1280);
    expect(renderHook(() => usePhoneEditor()).result.current).toBe(true);
  });

  it("uses the phone shell on a large landscape screen (height >500px)", () => {
    setNativePlatform("android");
    setUserAgent(ANDROID_UA);
    setViewport(1280, 800);
    expect(renderHook(() => usePhoneEditor()).result.current).toBe(true);
  });

  it("uses the phone shell on native iOS regardless of width", () => {
    setNativePlatform("ios");
    setUserAgent("Mozilla/5.0 (iPad) AppleWebKit/605.1.15 Safari/605.1.15");
    setViewport(768, 1024);
    expect(renderHook(() => usePhoneEditor()).result.current).toBe(true);
  });

  it("stays in the phone shell when a native screen rotates past both breakpoints", () => {
    setNativePlatform("android");
    setUserAgent(ANDROID_UA);
    setViewport(800, 1280);
    const hook = renderHook(() => usePhoneEditor());
    expect(hook.result.current).toBe(true);
    setViewport(1280, 800);
    expect(hook.result.current).toBe(true);
  });
});

describe("usePhoneEditor on mobile web (UA + size gating unchanged)", () => {
  it("uses the phone shell for a small portrait mobile browser", () => {
    setNativePlatform(null);
    setUserAgent(ANDROID_UA);
    setViewport(390, 844);
    expect(renderHook(() => usePhoneEditor()).result.current).toBe(true);
  });

  it("uses the phone shell for a short landscape mobile browser", () => {
    setNativePlatform(null);
    setUserAgent(ANDROID_UA);
    setViewport(844, 390);
    expect(renderHook(() => usePhoneEditor()).result.current).toBe(true);
  });

  it("does not use the phone shell for a large mobile-browser viewport", () => {
    setNativePlatform(null);
    setUserAgent(ANDROID_UA);
    setViewport(800, 1280);
    expect(renderHook(() => usePhoneEditor()).result.current).toBe(false);
  });

  it("does not use the phone shell for a tall landscape mobile-browser viewport", () => {
    setNativePlatform(null);
    setUserAgent(ANDROID_UA);
    setViewport(1280, 800);
    expect(renderHook(() => usePhoneEditor()).result.current).toBe(false);
  });

  it("keeps a resized desktop browser in the desktop workspace", () => {
    setNativePlatform("web");
    setUserAgent(DESKTOP_UA);
    setViewport(390, 844);
    expect(renderHook(() => usePhoneEditor()).result.current).toBe(false);
  });

  it("reacts to crossing the size breakpoint on mobile web", () => {
    setNativePlatform(null);
    setUserAgent(ANDROID_UA);
    setViewport(390, 844);
    const hook = renderHook(() => usePhoneEditor());
    expect(hook.result.current).toBe(true);
    setViewport(800, 1280);
    expect(hook.result.current).toBe(false);
  });
});

describe("usePhoneEditor desktop platform gate", () => {
  it("never uses the phone shell on the desktop app", () => {
    setNativePlatform("android");
    setUserAgent(ANDROID_UA);
    (window as unknown as { openreel?: unknown }).openreel = { platform: "desktop" };
    setViewport(390, 844);
    expect(renderHook(() => usePhoneEditor()).result.current).toBe(false);
  });
});
