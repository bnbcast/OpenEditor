import { isNativeAndroid } from "./capacitor-bridge";
import { MOTION_CREATOR_ENABLED } from "../config/features";

/**
 * Android hardware-back handling for the native (Capacitor) shell.
 *
 * Web-safe by construction: the Capacitor plugins and the app stores are
 * only loaded through dynamic imports after `isNativeAndroid()` passes, so
 * the browser build never pulls the native chunks (and store imports stay
 * out of the module graph, avoiding import cycles at startup).
 *
 * Back-button priority (first match consumes the press):
 *   1. An open mobile sheet (AI / Export / Captions), then an open UI modal,
 *      context menu, settings dialog, or scene-detection dialog
 *                                  -> close it.
 *   2. Any route != welcome/editor -> go to `#/welcome`.
 *   3. Editor route              -> force-save, then go to `#/recent`
 *                                   (stays put if the save fails).
 *   4. Welcome route             -> exit the app.
 */

/** Minimal structural slice of the @capacitor/app plugin (see media-picker.ts). */
interface ListenerHandle {
  remove: () => Promise<void>;
}

interface CapacitorApp {
  addListener(eventName: "backButton", listener: () => Promise<void>): Promise<ListenerHandle>;
  addListener(
    eventName: "appStateChange",
    listener: (state: { isActive: boolean }) => Promise<void>,
  ): Promise<ListenerHandle>;
  exitApp: () => Promise<void>;
}

const VALID_ROUTES = ["welcome", "editor", "new", "templates", "recent", "share", "motion"] as const;
type AppRoute = (typeof VALID_ROUTES)[number];

/** Mirrors `parseHash` in hooks/use-router.ts (unknown hashes are `welcome`). */
function currentRoute(): AppRoute {
  if (typeof window === "undefined") return "welcome";
  const cleanHash = window.location.hash.replace(/^#\/?/, "");
  const [path] = cleanHash.split("?");
  const first = path.split("/")[0] || "welcome";
  if (first === "motion" && !MOTION_CREATOR_ENABLED) return "editor";
  return (VALID_ROUTES as readonly string[]).includes(first) ? (first as AppRoute) : "welcome";
}

async function tryIsExporting(): Promise<boolean> {
  try {
    const { useUIStore } = await import("../stores/ui-store");
    return useUIStore.getState().exportState?.isExporting === true;
  } catch {
    return false;
  }
}

async function tryCloseActiveOverlay(): Promise<boolean> {
  // Mobile sheets are parent-controlled (no store to read), so they register
  // close callbacks in the sheet stack; on phones they sit above everything.
  try {
    const { closeTopMobileSheet } = await import("./mobile-sheet-stack");
    if (closeTopMobileSheet()) return true;
  } catch {
    // Fall through to the remaining overlay checks.
  }
  try {
    const { useUIStore } = await import("../stores/ui-store");
    const state = useUIStore.getState();
    if (state.activeModal && typeof state.closeModal === "function") {
      state.closeModal();
      return true;
    }
    if (state.contextMenu?.visible === true && typeof state.hideContextMenu === "function") {
      state.hideContextMenu();
      return true;
    }
  } catch {
    // Fall through to the remaining overlay checks.
  }
  try {
    const { useSettingsStore } = await import("../stores/settings-store");
    const state = useSettingsStore.getState();
    if (state.settingsOpen && typeof state.closeSettings === "function") {
      state.closeSettings();
      return true;
    }
  } catch {
    // Fall through to the remaining overlay checks.
  }
  try {
    const { useSceneDetectionDialogStore } = await import("../stores/scene-detection-dialog-store");
    const state = useSceneDetectionDialogStore.getState();
    if (state.clipId && typeof state.close === "function") {
      state.close();
      return true;
    }
  } catch {
    // No overlay closed — the caller falls through to route handling.
  }
  return false;
}

/** Returns true only when the save completed; never throws. */
async function tryForceSave(): Promise<boolean> {
  try {
    const { useProjectStore } = await import("../stores/project-store");
    await useProjectStore.getState().forceSave();
    return true;
  } catch {
    return false;
  }
}

async function hideSplashScreen(): Promise<void> {
  try {
    const mod = (await import("@capacitor/splash-screen")) as unknown as {
      SplashScreen?: { hide: () => Promise<void> };
      default?: { hide: () => Promise<void> };
    };
    const SplashScreen = mod.SplashScreen ?? mod.default;
    if (typeof SplashScreen?.hide === "function") await SplashScreen.hide();
  } catch {
    // Splash plugin unavailable or already hidden — never block startup on it.
  }
}

function removeQuietly(handle: { remove: () => Promise<void> } | null): void {
  if (!handle) return;
  try {
    void handle.remove().catch(() => undefined);
  } catch {
    // Listener already gone — removal is best-effort.
  }
}

let activeCleanup: (() => void) | null = null;
let installInFlight: Promise<() => void> | null = null;

async function install(): Promise<(() => void) | null> {
  let App: CapacitorApp | undefined;
  try {
    const mod = (await import("@capacitor/app")) as unknown as {
      App?: CapacitorApp;
      default?: CapacitorApp;
    };
    App = mod.App ?? mod.default;
  } catch {
    App = undefined;
  }
  if (!App || typeof App.addListener !== "function" || typeof App.exitApp !== "function") {
    await hideSplashScreen();
    return null;
  }
  const app: CapacitorApp = App;

  const onBackButton = async (): Promise<void> => {
    try {
      if (await tryCloseActiveOverlay()) return;

      const route = currentRoute();
      // Never navigate away mid-export: leaving unmounts the export runner
      // and silently aborts the encode. Consume the press and stay.
      if (route === "editor" && (await tryIsExporting())) return;
      if (route === "editor") {
        // Stay on the editor when the save fails so no work is silently lost.
        if (await tryForceSave()) window.location.hash = "#/recent";
        return;
      }
      if (route !== "welcome") {
        window.location.hash = "#/welcome";
        return;
      }
      try {
        await app.exitApp();
      } catch {
        // Exit is best-effort; there is nowhere further back to go.
      }
    } catch {
      // A back press must never surface as an unhandled rejection.
    }
  };

  const onAppStateChange = async ({ isActive }: { isActive: boolean }): Promise<void> => {
    if (!isActive) await tryForceSave();
  };

  let backHandle: { remove: () => Promise<void> } | null = null;
  try {
    backHandle = await app.addListener("backButton", onBackButton);
  } catch {
    backHandle = null;
  }
  let stateHandle: { remove: () => Promise<void> } | null = null;
  try {
    stateHandle = await app.addListener("appStateChange", onAppStateChange);
  } catch {
    stateHandle = null;
  }

  await hideSplashScreen();

  let cleanedUp = false;
  const cleanup = (): void => {
    if (cleanedUp) return;
    cleanedUp = true;
    activeCleanup = null;
    removeQuietly(backHandle);
    removeQuietly(stateHandle);
  };
  return cleanup;
}

/**
 * Registers the Android back-button / app-state listeners (native only) and
 * hides the splash screen. Resolves to a cleanup that removes the listeners.
 * Idempotent: concurrent or repeated calls share a single registration
 * until the returned cleanup runs. Never rejects — on web, or if a native
 * plugin fails to load, it resolves to a no-op cleanup.
 */
async function startInstallation(): Promise<() => void> {
  try {
    if (!isNativeAndroid()) return () => undefined;
    const cleanup = await install();
    // Unavailable plugin: do NOT cache the no-op cleanup, so a later call
    // can retry registration instead of being permanently stuck uninstalled.
    if (!cleanup) return () => undefined;
    activeCleanup = cleanup;
    return cleanup;
  } catch {
    await hideSplashScreen();
    return () => undefined;
  }
}

export function useAndroidBackButton(): Promise<() => void> {
  if (activeCleanup) return Promise.resolve(activeCleanup);
  if (installInFlight) return installInFlight;

  const promise = startInstallation();
  installInFlight = promise;
  void promise.then(() => {
    if (installInFlight === promise) installInFlight = null;
  });
  return promise;
}
