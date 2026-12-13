import { isNativeAndroid, isNativeMobile } from "./capacitor-bridge";

/**
 * Android share / "open with" intake for the native (Capacitor) shell.
 *
 * AndroidManifest declares VIEW / SEND / SEND_MULTIPLE filters, and the
 * native OpenEditorIntake plugin (apps/mobile/.../IntakePlugin.java) copies
 * every shared Uri into cacheDir/intake, then reports
 * { files: [{ path, name, mime }] } — retained for the first listener on a
 * cold launch, and also returned by getPendingIntake() as the launch
 * bridge. JS cannot read those native paths directly, so each file is
 * fetched through Capacitor.convertFileSrc(path) (Capacitor's local file
 * server) to a Blob, wrapped in a File and fed into the same import flow
 * MobileProjectHome uses (preserve current project -> new project ->
 * editor/media -> importMedia per file).
 *
 * Web-safe by construction: the plugin is resolved off the Capacitor
 * global and the app stores are only loaded through dynamic imports after
 * a native check passes (mirrors useAndroidBackButton.ts). Every failure
 * is swallowed to a toast/console line — the app must still boot when the
 * plugin is absent or a copy/fetch/import fails.
 */

export interface IntakeFile {
  path: string;
  name: string;
  mime: string;
}

interface IntakePayload {
  files?: unknown;
}

interface IntakeListenerHandle {
  remove: () => Promise<void>;
}

interface OpenEditorIntakePlugin {
  addListener(
    eventName: "intake",
    listener: (payload: IntakePayload) => void,
  ): Promise<IntakeListenerHandle>;
  getPendingIntake(): Promise<IntakePayload>;
}

interface CapacitorGlobalShape {
  convertFileSrc?: (filePath: string) => string;
  Plugins?: Record<string, unknown>;
  registerPlugin?: (pluginName: string) => unknown;
}

const INTAKE_PLUGIN_NAME = "OpenEditorIntake";

function capacitorGlobal(): CapacitorGlobalShape | undefined {
  if (typeof window === "undefined") return undefined;
  try {
    return (window as unknown as { Capacitor?: CapacitorGlobalShape }).Capacitor;
  } catch {
    return undefined;
  }
}

function isIntakePlugin(candidate: unknown): candidate is OpenEditorIntakePlugin {
  if (!candidate || typeof candidate !== "object") return false;
  const plugin = candidate as Partial<OpenEditorIntakePlugin>;
  return typeof plugin.addListener === "function" && typeof plugin.getPendingIntake === "function";
}

/**
 * Resolve the native plugin. `Capacitor.Plugins.OpenEditorIntake` is only
 * populated once registerPlugin() has been called for it (Capacitor 8 JS
 * proxy), so fall back to registering it here. Never throws.
 */
function resolveIntakePlugin(): OpenEditorIntakePlugin | null {
  try {
    const cap = capacitorGlobal();
    if (!cap) return null;
    const direct = cap.Plugins?.[INTAKE_PLUGIN_NAME];
    if (isIntakePlugin(direct)) return direct;
    if (typeof cap.registerPlugin === "function") {
      const registered = cap.registerPlugin(INTAKE_PLUGIN_NAME);
      if (isIntakePlugin(registered)) return registered;
    }
  } catch {
    // Plugin unavailable — intake is best-effort.
  }
  return null;
}

function convertFileSrc(path: string): string {
  try {
    const convert = capacitorGlobal()?.convertFileSrc;
    if (typeof convert === "function") return convert(path);
  } catch {
    // Fall through to the raw path.
  }
  return path;
}

function saneMime(mime: unknown): string | null {
  if (typeof mime !== "string") return null;
  const clean = mime.trim();
  if (!clean || clean.includes("*")) return null;
  return clean;
}

function normalizeFiles(payload: unknown): IntakeFile[] {
  if (!payload || typeof payload !== "object") return [];
  const files = (payload as IntakePayload).files;
  if (!Array.isArray(files)) return [];
  const normalized: IntakeFile[] = [];
  for (const entry of files) {
    if (!entry || typeof entry !== "object") continue;
    const record = entry as Record<string, unknown>;
    const path = typeof record.path === "string" ? record.path.trim() : "";
    if (!path) continue;
    const fromPath =
      path
        .split(/[\\/]/)
        .filter(Boolean)
        .pop() ?? "";
    const name =
      typeof record.name === "string" && record.name.trim() ? record.name.trim() : fromPath || "shared-media";
    normalized.push({ path, name, mime: saneMime(record.mime) ?? "" });
  }
  return normalized;
}

async function fetchIntakeFile(intake: IntakeFile): Promise<File> {
  const response = await fetch(convertFileSrc(intake.path));
  if (!response.ok) {
    throw new Error(`Could not read the shared file (HTTP ${response.status}).`);
  }
  const blob = await response.blob();
  const type = saneMime(intake.mime) ?? saneMime(blob.type) ?? "application/octet-stream";
  return new File([blob], intake.name, { type });
}

/**
 * Mirror of MobileProjectHome's importFiles loop: preserve the current
 * project, start a new one, land on the editor media section, then import
 * each shared file in order. Never throws.
 */
async function importIntakeFiles(files: IntakeFile[]): Promise<void> {
  let toastError: ((title: string, message?: string) => void) | null = null;
  try {
    const [{ useProjectStore }, replacement, workspace, notifications, i18n] = await Promise.all([
      import("../stores/project-store"),
      import("../services/project-replacement"),
      import("../stores/editor-workspace-store"),
      import("../stores/notification-store"),
      import("@openreel/i18n/translate"),
    ]);
    const { translateNow } = i18n;
    toastError = notifications.toast.error;
    const store = useProjectStore.getState();

    await replacement.saveCurrentProjectForReplacement(store.project.id);
    useProjectStore.getState().createNewProject("New Project");
    const projectId = useProjectStore.getState().project.id;
    workspace.useEditorWorkspaceStore.getState().setSection("media");
    // useRouter.navigate("editor") is exactly this hash assignment.
    window.location.hash = "#/editor";

    for (const intake of files) {
      if (useProjectStore.getState().project.id !== projectId) break;
      let file: File;
      try {
        file = await fetchIntakeFile(intake);
      } catch (error) {
        toastError(
          translateNow("Could not import {name}", { name: intake.name }),
          error instanceof Error ? error.message : undefined,
        );
        continue;
      }
      const result = await useProjectStore.getState().importMedia(file);
      if (!result.success) {
        toastError(
          translateNow("Could not import {name}", { name: intake.name }),
          result.error?.message,
        );
      }
    }
  } catch (error) {
    console.error("[openreel] share intake failed", error);
    try {
      const { translateNow } = await import("@openreel/i18n/translate");
      toastError?.(
        translateNow("Could not start the project"),
        translateNow("Your current project is still available. Try again."),
      );
    } catch {
      // Toast/i18n unavailable — the console line above is the record.
    }
  }
}

// Paths already imported (or in flight) this page session. The same batch
// arrives twice on a cold launch (retained "intake" event + the
// getPendingIntake() pull), so de-dupe by native path before processing.
const seenPaths = new Set<string>();
let processingChain: Promise<void> = Promise.resolve();

function enqueueIntake(payload: unknown): void {
  const fresh = normalizeFiles(payload).filter((file) => {
    if (seenPaths.has(file.path)) return false;
    seenPaths.add(file.path);
    return true;
  });
  if (!fresh.length) return;
  processingChain = processingChain
    .then(() => importIntakeFiles(fresh))
    .catch((error: unknown) => console.error("[openreel] share intake failed", error));
}

async function install(): Promise<(() => void) | null> {
  // The intake plugin is Android-only; iOS/web simply never register.
  if (!isNativeAndroid()) return null;
  const plugin = resolveIntakePlugin();
  if (!plugin) return null;

  let handle: IntakeListenerHandle | null = null;
  try {
    handle = await plugin.addListener("intake", (payload) => enqueueIntake(payload));
  } catch (error) {
    console.error("[openreel] share intake listener failed", error);
    return null;
  }

  try {
    enqueueIntake(await plugin.getPendingIntake());
  } catch {
    // The listener above is still live for share intents while running.
  }

  let cleanedUp = false;
  const cleanup = (): void => {
    if (cleanedUp) return;
    cleanedUp = true;
    activeCleanup = null;
    try {
      void handle?.remove().catch(() => undefined);
    } catch {
      // Listener already gone — removal is best-effort.
    }
  };
  return cleanup;
}

let activeCleanup: (() => void) | null = null;
let installInFlight: Promise<(() => void) | null> | null = null;

/**
 * Registers the Android share/open-with intake listener (native only) and
 * pulls any pending launch batch. Resolves to a cleanup that removes the
 * listener. Idempotent: concurrent or repeated calls share one
 * registration. Never rejects — off native Android, or when the plugin is
 * unavailable, it resolves to a no-op cleanup (and does not cache it, so a
 * later call can retry).
 */
export function initShareIntents(): Promise<() => void> {
  if (activeCleanup) return Promise.resolve(activeCleanup);
  if (installInFlight) {
    return installInFlight.then((cleanup) => cleanup ?? (() => undefined));
  }
  if (typeof window === "undefined" || !isNativeMobile()) {
    return Promise.resolve(() => undefined);
  }

  const promise = install().catch((error: unknown) => {
    console.error("[openreel] share intake install failed", error);
    return null;
  });
  installInFlight = promise;
  void promise.then((cleanup) => {
    if (installInFlight === promise) installInFlight = null;
    if (cleanup) activeCleanup = cleanup;
  });
  return promise.then((cleanup) => cleanup ?? (() => undefined));
}
