import { useEffect } from "react";
import { loadEditorModule } from "../editor-loader";
import { useEngineStore } from "../stores/engine-store";

let editorInitPromise: Promise<void> | null = null;

function mark(name: string): void {
  try {
    performance.mark(name);
  } catch {
    // Marks are diagnostics only.
  }
}

/**
 * Lazily initialize the editor chunk, the engines (WebGPU adapter/device,
 * audio, playback, export) and the effects bridge, exactly once.
 *
 * This used to run as an idle warm-up while the welcome screen was showing,
 * which loaded the whole editor (and its GPU process) before the user ever
 * entered it and inflated idle RAM (WEBVIEW-RAM-REDUCTION items 1a/1b).
 * Callers must therefore only invoke this on editor intent: entering the
 * `#/editor`/`#/new` route, or an explicit open/new-project action. Nothing
 * on the welcome screen needs an initialized engine store: template previews
 * use the lazily created template engine (`getTemplateEngine`), template
 * thumbnails construct their own title/graphics engines, and the editor's
 * own initialization hook initializes the engines/bridges on mount anyway.
 *
 * Concurrent and repeated calls share one promise. A failure is logged and
 * clears the singleton so the next intent trigger (or the editor's own
 * initialization) can retry; the effects bridge stays a dynamic import so
 * its GPU context is not part of any eagerly loaded chunk.
 */
export function ensureEditorInitialized(): Promise<void> {
  editorInitPromise ??= (async (): Promise<void> => {
    mark("openreel:warm-start");
    try {
      await loadEditorModule();
      mark("openreel:warm-editor");
      await useEngineStore.getState().initialize();
      const bridge = await import("../bridges/effects-bridge");
      await bridge.initializeEffectsBridge();
    } catch (error) {
      editorInitPromise = null;
      console.warn("[editor] initialization failed", error);
    } finally {
      mark("openreel:warm-done");
    }
  })();
  return editorInitPromise;
}

function isEditorIntentHash(hash: string): boolean {
  return hash.startsWith("#/editor") || hash.startsWith("#/new");
}

/**
 * Arms editor initialization for when the user actually enters the editor.
 * Kept for existing callers (mounted by the welcome screen): it no longer
 * preloads anything on idle — it only delegates to the shared
 * `ensureEditorInitialized` singleton once the route shows editor intent.
 */
export function useEditorPreload(shouldPreload: boolean): void {
  useEffect(() => {
    if (!shouldPreload) return;
    const ensureOnEditorIntent = () => {
      if (isEditorIntentHash(window.location.hash)) {
        void ensureEditorInitialized();
      }
    };
    ensureOnEditorIntent();
    window.addEventListener("hashchange", ensureOnEditorIntent);
    return () => window.removeEventListener("hashchange", ensureOnEditorIntent);
  }, [shouldPreload]);
}
