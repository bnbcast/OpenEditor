// Haptic feedback for native (Capacitor) shells; a no-op on web.
//
// Web-safe by construction: no static imports at all. The
// @capacitor/haptics plugin is loaded with a dynamic import only after
// `window.Capacitor.getPlatform()` reports a native platform ("android"
// or "ios"), so plain browser builds never fetch the plugin chunk.
//
// Every exported helper is best-effort: platform checks, importing the
// plugin, and invoking it are all wrapped so that any failure (bridge
// throwing, plugin absent, device lacking haptics, ...) is swallowed.
// These functions never reject and can be fire-and-forget called from
// any UI event handler.
//
// Plugin API assumed (@capacitor/haptics, Capacitor 6-8):
//   Haptics.impact({ style: "LIGHT" })        -> Promise<void>
//   Haptics.notification({ type: "SUCCESS" }) -> Promise<void>
//   Haptics.notification({ type: "WARNING" }) -> Promise<void>
//   Haptics.selectionChanged()                -> Promise<void>
// The module exposes the plugin as a named `Haptics` export (with a
// default export accepted defensively, mirroring the other native
// helpers in this directory).

type CapacitorBridge = {
  getPlatform?: () => string;
};

/** Structural minimum of @capacitor/haptics used here. */
type CapacitorHaptics = {
  impact?: (options?: { style: "LIGHT" | "MEDIUM" | "HEAVY" }) => Promise<void>;
  notification?: (options?: { type: "SUCCESS" | "WARNING" | "ERROR" }) => Promise<void>;
  selectionChanged?: () => Promise<void>;
};

type HapticsModule = {
  Haptics?: CapacitorHaptics;
  default?: CapacitorHaptics;
};

/** True only inside a Capacitor native shell (Android/iOS). Never on web. */
function isNativeMobilePlatform(): boolean {
  if (typeof window === "undefined") return false;
  try {
    const bridge = (window as unknown as { Capacitor?: CapacitorBridge }).Capacitor;
    const platform = bridge?.getPlatform?.();
    return platform === "android" || platform === "ios";
  } catch {
    // Bridge present but getPlatform threw — treat as web.
    return false;
  }
}

let cachedHaptics: CapacitorHaptics | null = null;
let hapticsLoadPromise: Promise<CapacitorHaptics | null> | null = null;

/**
 * Loads the haptics plugin once and caches the resolved module for all
 * subsequent calls. Concurrent callers share the in-flight import. A
 * failed load is not cached, so a later call may retry.
 */
function loadHaptics(): Promise<CapacitorHaptics | null> {
  if (cachedHaptics) return Promise.resolve(cachedHaptics);
  if (hapticsLoadPromise) return hapticsLoadPromise;

  hapticsLoadPromise = (async (): Promise<CapacitorHaptics | null> => {
    try {
      // @ts-ignore - optional native dependency; may be absent on web builds
      const mod = (await import("@capacitor/haptics")) as unknown as HapticsModule;
      const haptics = mod.Haptics ?? mod.default ?? null;
      if (haptics) cachedHaptics = haptics;
      return haptics;
    } catch {
      return null;
    } finally {
      // Clear the in-flight handle (success is served from `cachedHaptics`;
      // failure may be retried by a later call). Concurrent callers already
      // hold a reference to this promise, so this does not affect them.
      hapticsLoadPromise = null;
    }
  })();
  return hapticsLoadPromise;
}

/** Light tap for selections (e.g. picker tab changes). No-op on web. */
export async function hapticSelection(): Promise<void> {
  try {
    if (!isNativeMobilePlatform()) return;
    const haptics = await loadHaptics();
    if (typeof haptics?.selectionChanged === "function") {
      await haptics.selectionChanged();
    }
  } catch {
    // Haptics are best-effort feedback — never surface failures.
  }
}

/** Light impact for ordinary taps/presses. No-op on web. */
export async function hapticLight(): Promise<void> {
  try {
    if (!isNativeMobilePlatform()) return;
    const haptics = await loadHaptics();
    if (typeof haptics?.impact === "function") {
      await haptics.impact({ style: "LIGHT" });
    }
  } catch {
    // Haptics are best-effort feedback — never surface failures.
  }
}

/** Success notification (e.g. save/share completed). No-op on web. */
export async function hapticSuccess(): Promise<void> {
  try {
    if (!isNativeMobilePlatform()) return;
    const haptics = await loadHaptics();
    if (typeof haptics?.notification === "function") {
      await haptics.notification({ type: "SUCCESS" });
    }
  } catch {
    // Haptics are best-effort feedback — never surface failures.
  }
}

/** Warning notification (e.g. validation failure). No-op on web. */
export async function hapticWarning(): Promise<void> {
  try {
    if (!isNativeMobilePlatform()) return;
    const haptics = await loadHaptics();
    if (typeof haptics?.notification === "function") {
      await haptics.notification({ type: "WARNING" });
    }
  } catch {
    // Haptics are best-effort feedback — never surface failures.
  }
}
