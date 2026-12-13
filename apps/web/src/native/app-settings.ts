// Open the OS settings page where microphone permission can be granted
// after it was denied — the recovery path for a denied voice-over take.
//
// Native (Capacitor/Android): the custom `OpenEditorSettings` plugin
// (SettingsPlugin.java, registered by the integrator in MainActivity)
// opens this app's App-info page. Web/desktop: the Electron bridge's
// microphone settings (`window.openreel.microphone.openSettings`), the
// same fallback the voice-over panel used before the native plugin.
//
// Web-safe by construction: no static Capacitor imports; the native
// plugin is reached through the global Capacitor bridge and every
// failure is swallowed, so callers can fire-and-forget from a click
// handler.

import { isNativeMobile } from "./capacitor-bridge";

/** Structural minimum of the OpenEditorSettings native plugin. */
interface OpenEditorSettingsPlugin {
  openAppSettings: () => Promise<void>;
}

/** Structural minimum of the parts of the global Capacitor bridge used here. */
interface CapacitorBridgeForSettings {
  Plugins?: { OpenEditorSettings?: OpenEditorSettingsPlugin };
  registerPlugin?: (name: string) => OpenEditorSettingsPlugin;
}

function getCapacitorBridge(): CapacitorBridgeForSettings | undefined {
  try {
    return (window as unknown as { Capacitor?: CapacitorBridgeForSettings }).Capacitor;
  } catch {
    return undefined;
  }
}

/**
 * Open the settings page that lets the user grant microphone access.
 *
 * Native first: `Plugins.OpenEditorSettings.openAppSettings()`. The
 * plugin proxy only lands on `Capacitor.Plugins` after a JS
 * `registerPlugin('OpenEditorSettings')` call, so when it is missing
 * but the bridge can register it, register on the fly (the native
 * PluginHeader then routes the call). Web/desktop: fall back to the
 * Electron microphone bridge. Never rejects — a missing plugin or
 * bridge is a silent no-op.
 */
export async function openAppSettings(): Promise<void> {
  try {
    if (typeof window === "undefined") return;
    const bridge = getCapacitorBridge();
    let plugin = bridge?.Plugins?.OpenEditorSettings;
    if (!plugin && isNativeMobile() && typeof bridge?.registerPlugin === "function") {
      plugin = bridge.registerPlugin("OpenEditorSettings");
    }
    if (plugin && typeof plugin.openAppSettings === "function") {
      await plugin.openAppSettings();
      return;
    }
    // Native without the plugin registered yet (integrator pending): the
    // desktop bridge does not exist here, so there is nothing to fall back to.
    if (isNativeMobile()) return;
    await window.openreel?.microphone?.openSettings();
  } catch {
    // Best-effort recovery affordance — never surface failures.
  }
}
