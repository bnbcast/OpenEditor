import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { usePhoneOrientation } from "./usePhoneOrientation";

// Simulate a viewport and evaluate the real media queries against it.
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
});

afterEach(() => {
  if (originalCapacitorDescriptor) {
    Object.defineProperty(window, "Capacitor", originalCapacitorDescriptor);
  } else {
    Reflect.deleteProperty(window, "Capacitor");
  }
  listeners.clear();
  vi.restoreAllMocks();
});

describe("usePhoneOrientation on native (Capacitor)", () => {
  it("reports landscape on a large native screen taller than 500px", () => {
    setNativePlatform("android");
    setViewport(1280, 800);
    expect(renderHook(() => usePhoneOrientation()).result.current.isPhoneLandscape).toBe(true);
  });

  it("reports portrait on a large native portrait screen", () => {
    setNativePlatform("android");
    setViewport(800, 1280);
    expect(renderHook(() => usePhoneOrientation()).result.current.isPhoneLandscape).toBe(false);
  });

  it("reports landscape on native iOS regardless of height/pointer", () => {
    setNativePlatform("ios");
    coarse = false;
    hoverNone = false;
    setViewport(1180, 820);
    expect(renderHook(() => usePhoneOrientation()).result.current.isPhoneLandscape).toBe(true);
  });

  it("updates when a large native screen rotates", () => {
    setNativePlatform("android");
    setViewport(800, 1280);
    const hook = renderHook(() => usePhoneOrientation());
    expect(hook.result.current.isPhoneLandscape).toBe(false);
    setViewport(1280, 800);
    expect(hook.result.current.isPhoneLandscape).toBe(true);
  });
});

describe("usePhoneOrientation on mobile web (capped query unchanged)", () => {
  it("reports landscape for a short coarse-pointer landscape viewport", () => {
    setNativePlatform(null);
    setViewport(844, 390);
    expect(renderHook(() => usePhoneOrientation()).result.current.isPhoneLandscape).toBe(true);
  });

  it("does not report landscape for a tall landscape viewport", () => {
    setNativePlatform(null);
    setViewport(1280, 800);
    expect(renderHook(() => usePhoneOrientation()).result.current.isPhoneLandscape).toBe(false);
  });

  it("does not report landscape without a coarse pointer / no hover", () => {
    setNativePlatform(null);
    coarse = false;
    hoverNone = false;
    setViewport(844, 390);
    expect(renderHook(() => usePhoneOrientation()).result.current.isPhoneLandscape).toBe(false);
  });
});
