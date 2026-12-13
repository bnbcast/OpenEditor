// Native (Capacitor) status-bar helpers.
//
// Web-safe by construction: no static Capacitor imports. The
// @capacitor/status-bar plugin is only loaded through a dynamic import
// after `isNativeMobile()` passes (mirroring useAndroidBackButton.ts and
// export-delivery.ts), so plain browser builds never fetch it and every
// helper below is a no-op on web.
//
// Android 15+ limitation: Android enforces edge-to-edge display there, so
// `overlaysWebView` / `backgroundColor` — and the setOverlaysWebView /
// setBackgroundColor plugin calls — are unavailable on Android 15+. The
// status bar sits transparently over the webview and CSS safe-area insets
// are the primary layout mechanism (see apps/mobile/capacitor.config.ts).
// setStyle/show/hide still apply, but they cannot reserve or paint space
// behind the bar on Android 15+.

import { isNativeMobile } from "./capacitor-bridge";

/** Minimal structural slice of the @capacitor/status-bar plugin. */
interface CapacitorStatusBar {
  setStyle: (options: { style: unknown }) => Promise<void>;
  show: () => Promise<void>;
  hide: () => Promise<void>;
}

interface StatusBarModule {
  StatusBar?: CapacitorStatusBar;
  /** Enum-like export; `Style.Dark` is `'DARK'` (light text on dark backgrounds). */
  Style?: { Dark?: unknown; Light?: unknown; Default?: unknown };
  default?: CapacitorStatusBar;
}

/** Loads the plugin on native only; returns null on web or if unavailable. Never throws. */
async function loadStatusBarModule(): Promise<StatusBarModule | null> {
  try {
    if (!isNativeMobile()) return null;
    // @ts-ignore - optional native dependency; may be absent on web builds
    const mod = (await import("@capacitor/status-bar")) as unknown as StatusBarModule;
    return mod ?? null;
  } catch {
    return null;
  }
}

function resolveStatusBar(mod: StatusBarModule | null): CapacitorStatusBar | undefined {
  return mod?.StatusBar ?? mod?.default;
}

/**
 * Native only: set the status-bar style to DARK (light text for dark
 * backgrounds), then show the bar. No-op on web. Never rejects — a failed
 * setStyle does not prevent the show attempt, and any plugin failure is
 * swallowed so startup never breaks on the status bar.
 */
export async function initStatusBar(): Promise<void> {
  const mod = await loadStatusBarModule();
  const StatusBar = resolveStatusBar(mod);
  if (!StatusBar) return;
  try {
    if (typeof StatusBar.setStyle === "function") {
      await StatusBar.setStyle({ style: mod?.Style?.Dark ?? "DARK" });
    }
  } catch {
    // Best-effort only — still try to show the bar below.
  }
  try {
    if (typeof StatusBar.show === "function") await StatusBar.show();
  } catch {
    // Best-effort only — startup must never fail on the status bar.
  }
}

/** Native only: hide the status bar. No-op on web. Never rejects. */
export async function hideStatusBar(): Promise<void> {
  const StatusBar = resolveStatusBar(await loadStatusBarModule());
  if (!StatusBar) return;
  try {
    if (typeof StatusBar.hide === "function") await StatusBar.hide();
  } catch {
    // Best-effort only.
  }
}

/** Native only: show the status bar. No-op on web. Never rejects. */
export async function showStatusBar(): Promise<void> {
  const StatusBar = resolveStatusBar(await loadStatusBarModule());
  if (!StatusBar) return;
  try {
    if (typeof StatusBar.show === "function") await StatusBar.show();
  } catch {
    // Best-effort only.
  }
}
