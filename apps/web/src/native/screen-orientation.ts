import { isNativeMobile } from "./capacitor-bridge";

/**
 * Screen-orientation lock for the native (Capacitor) shell.
 *
 * Native only: the @capacitor/screen-orientation plugin is loaded via a
 * dynamic import behind `isNativeMobile()`, so the web build never pulls
 * the native chunk. Both helpers swallow every failure and never reject —
 * orientation locking is best-effort and must never block the editor.
 *
 * Caveat — Android 16+ large screens: apps targeting Android 16
 * (API 36+) can no longer lock orientation on devices with a smallest
 * width of 600dp or more (tablets, unfolded foldables); the system
 * ignores the lock and the device stays rotatable. There the lock call
 * simply has no effect, so callers must keep working in portrait too.
 */

/** Minimal structural slice of the @capacitor/screen-orientation plugin. */
interface ScreenOrientationPlugin {
  lock(options: { orientation: "landscape" }): Promise<void>;
  unlock(): Promise<void>;
}

async function loadScreenOrientation(): Promise<ScreenOrientationPlugin | null> {
  try {
    // @ts-ignore - optional native dependency; may be absent on web builds
    const mod = (await import("@capacitor/screen-orientation")) as unknown as {
      ScreenOrientation?: ScreenOrientationPlugin;
      default?: ScreenOrientationPlugin;
    };
    return mod.ScreenOrientation ?? mod.default ?? null;
  } catch {
    return null;
  }
}

/**
 * Locks the screen to landscape on native. On web there is no plugin, so
 * this falls back to a guarded fullscreen request (best-effort only).
 * Never rejects.
 */
export async function lockLandscape(): Promise<void> {
  try {
    if (isNativeMobile()) {
      const screenOrientation = await loadScreenOrientation();
      if (screenOrientation && typeof screenOrientation.lock === "function") {
        await screenOrientation.lock({ orientation: "landscape" });
      }
      return;
    }
  } catch {
    return;
  }

  // Web fallback: no-op apart from trying fullscreen, fully guarded.
  try {
    if (typeof document !== "undefined") {
      await document.documentElement?.requestFullscreen?.();
    }
  } catch {
    // Fullscreen unavailable or denied — best-effort only.
  }
}

/**
 * Releases any orientation lock held via {@link lockLandscape}
 * (native only; a no-op on web). Never rejects.
 */
export async function unlockOrientation(): Promise<void> {
  try {
    if (!isNativeMobile()) return;
    const screenOrientation = await loadScreenOrientation();
    if (screenOrientation && typeof screenOrientation.unlock === "function") {
      await screenOrientation.unlock();
    }
  } catch {
    // Best-effort only.
  }
}
