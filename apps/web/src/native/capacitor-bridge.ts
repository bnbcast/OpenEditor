export type NativePlatform = "android" | "ios" | "web";

/**
 * Global-based Capacitor detection (no static @capacitor imports), so this
 * module stays web-safe in a plain browser where Capacitor is absent.
 */
export function getNativePlatform(): NativePlatform {
  try {
    const platform = (window as any).Capacitor?.getPlatform?.();
    if (platform === "android" || platform === "ios") {
      return platform;
    }
    return "web";
  } catch {
    return "web";
  }
}

export function isNativeMobile(): boolean {
  return getNativePlatform() !== "web";
}

export function isNativeAndroid(): boolean {
  return getNativePlatform() === "android";
}

export function initNativePlatform(): NativePlatform {
  const platform = getNativePlatform();
  if (platform !== "web") {
    try {
      const persisted = navigator.storage?.persist?.();
      // persist() returns a promise; swallow rejection so startup never fails on it.
      persisted?.catch?.(() => {});
    } catch {
      // Best-effort only.
    }
  }
  return platform;
}
