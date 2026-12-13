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
 * editor/media -> importMedia per file). Project files (.oreel / .openreel /
 * .json) are the exception: they open AS the project through the same entry
 * services/open-files.ts uses for OS-opened projects (parseProjectContent ->
 * activateOpenedProject), sourced from the fetched File instead of the
 * desktop fs bridge (the cache copy is not kept as a save target); any media
 * shared alongside then imports into the opened project, and still lands in
 * a new project if the project file could not be opened.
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

/** Extensions that open as a project instead of importing as media (the project pickers' set). */
const PROJECT_INTAKE_EXTENSIONS = new Set([".oreel", ".openreel", ".json"]);

function intakeExtension(value: string): string {
  const base = value.split(/[\\/]/).filter(Boolean).pop() ?? "";
  const dot = base.lastIndexOf(".");
  return dot > 0 ? base.slice(dot).toLowerCase() : "";
}

function isProjectIntakeFile(file: IntakeFile): boolean {
  return PROJECT_INTAKE_EXTENSIONS.has(intakeExtension(file.name)) || PROJECT_INTAKE_EXTENSIONS.has(intakeExtension(file.path));
}

type IntakeToast = (title: string, message?: string) => void;
type IntakeTranslate = (source: string, vars?: Record<string, string | number>) => string;

/** Blob.text() where the WebView provides it; FileReader elsewhere (older WebViews, jsdom). */
async function readIntakeText(file: File): Promise<string> {
  if (typeof file.text === "function") return file.text();
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error ?? new Error("Could not read the shared file."));
    reader.onload = () => resolve(typeof reader.result === "string" ? reader.result : "");
    reader.readAsText(file);
  });
}

/**
 * Open a shared project file as the current project — the mobile counterpart
 * of defaultOpenFilesDeps().openProject in services/open-files.ts: parse the
 * file content, then activateOpenedProject (which preserves the current
 * project first). The content comes from the fetched File, not the desktop
 * window.openreel.fs bridge, and fileHandle stays null: the intake cache
 * copy is ephemeral and not a writable save target on native. Never throws;
 * failures are toasted and reported as false.
 */
async function openProjectIntakeFile(intake: IntakeFile, toastError: IntakeToast, translateNow: IntakeTranslate): Promise<boolean> {
  let file: File;
  try {
    file = await fetchIntakeFile(intake);
  } catch (error) {
    toastError(
      translateNow("Could not open {name}", { name: intake.name }),
      error instanceof Error ? error.message : undefined,
    );
    return false;
  }
  try {
    const [{ projectManager }, replacement, intent, onboarding] = await Promise.all([
      import("../services/project-manager"),
      import("../services/project-replacement"),
      import("../components/onboarding/shell/project-intent"),
      import("../stores/onboarding-store"),
    ]);
    const project = await projectManager.parseProjectContent(await readIntakeText(file));
    await intent.withUserProjectCreation(() => replacement.activateOpenedProject({ project, fileHandle: null }));
    onboarding.useOnboardingStore.getState().skip("user");
    window.location.hash = "#/editor";
    return true;
  } catch (error) {
    toastError(
      translateNow("Could not open {name}", { name: intake.name }),
      error instanceof Error ? error.message : undefined,
    );
    return false;
  }
}

/**
 * Mirror of MobileProjectHome's importFiles loop: preserve the current
 * project, start a new one, land on the editor media section, then import
 * each shared file in order. A project file in the batch instead opens as
 * the project first (see openProjectIntakeFile); media shared alongside it
 * imports into that opened project. Never throws.
 */
async function importIntakeFiles(files: IntakeFile[]): Promise<void> {
  let toastError: IntakeToast | null = null;
  let toastInfo: IntakeToast | null = null;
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
    toastInfo = notifications.toast.info;
    const store = useProjectStore.getState();

    const projectIntakes = files.filter(isProjectIntakeFile);
    const mediaIntakes = files.filter((file) => !isProjectIntakeFile(file));

    // One project at a time (mirrors routeOpenedFiles): the first project
    // file opens; any others are named and left alone.
    let projectId: string | null = null;
    if (projectIntakes.length) {
      const [first, ...rest] = projectIntakes;
      if (await openProjectIntakeFile(first, toastError, translateNow)) {
        projectId = useProjectStore.getState().project.id;
        if (rest.length) {
          toastInfo(
            translateNow("Opened one project"),
            translateNow("Only one project can be open at a time. {names} not opened.", {
              names: rest.map((file) => file.name).join(", "),
            }),
          );
        }
      }
    }

    if (!projectId) {
      // No (working) project file: media keeps the original flow — preserve
      // the current project and start a new one for them. A project-only
      // batch whose project failed has nothing left to do (already toasted).
      if (!mediaIntakes.length) return;
      await replacement.saveCurrentProjectForReplacement(store.project.id);
      useProjectStore.getState().createNewProject("New Project");
      projectId = useProjectStore.getState().project.id;
    }

    workspace.useEditorWorkspaceStore.getState().setSection("media");
    // useRouter.navigate("editor") is exactly this hash assignment.
    window.location.hash = "#/editor";

    for (const intake of mediaIntakes) {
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
