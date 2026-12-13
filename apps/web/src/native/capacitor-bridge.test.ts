import { afterEach, describe, expect, it, vi } from "vitest";
import {
  getNativePlatform,
  initNativePlatform,
  isNativeAndroid,
  isNativeMobile,
} from "./capacitor-bridge";

// The bridge reads Capacitor off `window`, so stub it there and remove it in
// afterEach; `navigator` is stubbed via vi.stubGlobal and restored there too.
const originalCapacitorDescriptor = Object.getOwnPropertyDescriptor(window, "Capacitor");

function setCapacitor(getPlatform: () => string): void {
  Object.defineProperty(window, "Capacitor", {
    configurable: true,
    value: { getPlatform },
  });
}

function clearCapacitor(): void {
  if (originalCapacitorDescriptor) {
    Object.defineProperty(window, "Capacitor", originalCapacitorDescriptor);
  } else {
    Reflect.deleteProperty(window, "Capacitor");
  }
}

function stubStoragePersist() {
  const persist = vi.fn(() => Promise.resolve(true));
  vi.stubGlobal("navigator", { storage: { persist } });
  return persist;
}

afterEach(() => {
  clearCapacitor();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("getNativePlatform", () => {
  it("defaults to web when Capacitor is absent", () => {
    clearCapacitor();
    expect(getNativePlatform()).toBe("web");
  });

  it("returns android when Capacitor reports android", () => {
    setCapacitor(() => "android");
    expect(getNativePlatform()).toBe("android");
  });

  it("returns ios when Capacitor reports ios", () => {
    setCapacitor(() => "ios");
    expect(getNativePlatform()).toBe("ios");
  });

  it("returns web when Capacitor getPlatform throws", () => {
    setCapacitor(() => {
      throw new Error("Capacitor unavailable");
    });
    expect(getNativePlatform()).toBe("web");
  });

  it("returns web for a non-native platform string", () => {
    setCapacitor(() => "web");
    expect(getNativePlatform()).toBe("web");
  });
});

describe("isNativeMobile and isNativeAndroid", () => {
  it("are both false on web without Capacitor", () => {
    clearCapacitor();
    expect(isNativeMobile()).toBe(false);
    expect(isNativeAndroid()).toBe(false);
  });

  it("are both true on android", () => {
    setCapacitor(() => "android");
    expect(isNativeMobile()).toBe(true);
    expect(isNativeAndroid()).toBe(true);
  });

  it("reports mobile but not android on ios", () => {
    setCapacitor(() => "ios");
    expect(isNativeMobile()).toBe(true);
    expect(isNativeAndroid()).toBe(false);
  });

  it("are both false when Capacitor getPlatform throws", () => {
    setCapacitor(() => {
      throw new Error("Capacitor unavailable");
    });
    expect(isNativeMobile()).toBe(false);
    expect(isNativeAndroid()).toBe(false);
  });
});

describe("initNativePlatform", () => {
  it("calls storage.persist on android and returns android", () => {
    setCapacitor(() => "android");
    const persist = stubStoragePersist();
    expect(initNativePlatform()).toBe("android");
    expect(persist).toHaveBeenCalledTimes(1);
  });

  it("calls storage.persist on ios and returns ios", () => {
    setCapacitor(() => "ios");
    const persist = stubStoragePersist();
    expect(initNativePlatform()).toBe("ios");
    expect(persist).toHaveBeenCalledTimes(1);
  });

  it("does not call storage.persist on web", () => {
    clearCapacitor();
    const persist = stubStoragePersist();
    expect(initNativePlatform()).toBe("web");
    expect(persist).not.toHaveBeenCalled();
  });

  it("does not call storage.persist when getPlatform throws", () => {
    setCapacitor(() => {
      throw new Error("Capacitor unavailable");
    });
    const persist = stubStoragePersist();
    expect(initNativePlatform()).toBe("web");
    expect(persist).not.toHaveBeenCalled();
  });
});
