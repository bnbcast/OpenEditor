import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

/**
 * `initShareIntents` resolves the native plugin off `window.Capacitor` and
 * loads the app stores through dynamic imports only after the native
 * check passes, so the stores are mocked at exactly those specifiers and
 * the module is re-imported fresh per test (`vi.resetModules()`), like
 * useAndroidBackButton.test.ts.
 */

type IntakeListener = (payload?: { files?: unknown }) => void;

const mocks = vi.hoisted(() => ({
  listeners: new Map<string, IntakeListener>(),
  removes: [] as Array<ReturnType<typeof vi.fn>>,
  addListener: vi.fn(),
  getPendingIntake: vi.fn(),
  projectState: { id: "existing-project" } as { id: string },
  createNewProject: vi.fn(),
  importMedia: vi.fn(),
  saveForReplacement: vi.fn(),
  activateOpenedProject: vi.fn(),
  parseProjectContent: vi.fn(),
  withUserProjectCreation: vi.fn(),
  skipOnboarding: vi.fn(),
  setSection: vi.fn(),
  toastError: vi.fn(),
  toastInfo: vi.fn(),
  fetch: vi.fn(),
}));

vi.mock("../stores/project-store", () => ({
  useProjectStore: {
    getState: () => ({
      project: mocks.projectState,
      createNewProject: mocks.createNewProject,
      importMedia: mocks.importMedia,
    }),
  },
}));
vi.mock("../services/project-replacement", () => ({
  saveCurrentProjectForReplacement: mocks.saveForReplacement,
  activateOpenedProject: mocks.activateOpenedProject,
}));
vi.mock("../services/project-manager", () => ({
  projectManager: { parseProjectContent: mocks.parseProjectContent },
}));
vi.mock("../components/onboarding/shell/project-intent", () => ({
  withUserProjectCreation: mocks.withUserProjectCreation,
}));
vi.mock("../stores/onboarding-store", () => ({
  useOnboardingStore: { getState: () => ({ skip: mocks.skipOnboarding }) },
}));
vi.mock("../stores/editor-workspace-store", () => ({
  useEditorWorkspaceStore: { getState: () => ({ setSection: mocks.setSection }) },
}));
vi.mock("../stores/notification-store", () => ({
  toast: { error: mocks.toastError, info: mocks.toastInfo },
}));
vi.mock("@openreel/i18n/translate", () => ({
  translateNow: (text: string) => text,
}));

const INTAKE_FILE = { path: "/data/user/0/video.openeditor.android/cache/intake/abc-clip.mp4", name: "clip.mp4", mime: "video/mp4" };

function setAndroidPlugin(): void {
  (window as unknown as { Capacitor: unknown }).Capacitor = {
    getPlatform: () => "android",
    convertFileSrc: (path: string) => `capacitor-file:${path}`,
    Plugins: {
      OpenEditorIntake: {
        addListener: mocks.addListener,
        getPendingIntake: mocks.getPendingIntake,
      },
    },
  };
}

function clearNative(): void {
  delete (window as unknown as { Capacitor?: unknown }).Capacitor;
}

const cleanups: Array<() => void> = [];

async function installShareIntents(): Promise<() => void> {
  vi.resetModules();
  const { initShareIntents } = await import("./share-intent");
  const cleanup = await initShareIntents();
  cleanups.push(cleanup);
  return cleanup;
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.listeners.clear();
  mocks.removes.length = 0;
  mocks.projectState.id = "existing-project";

  mocks.addListener.mockImplementation(async (...args: unknown[]) => {
    const [eventName, listener] = args as [string, IntakeListener];
    mocks.listeners.set(eventName, listener);
    const remove = vi.fn().mockResolvedValue(undefined);
    mocks.removes.push(remove);
    return { remove };
  });
  mocks.getPendingIntake.mockResolvedValue({ files: [] });
  mocks.saveForReplacement.mockResolvedValue(undefined);
  mocks.createNewProject.mockImplementation(() => {
    mocks.projectState.id = "new-project";
  });
  mocks.importMedia.mockResolvedValue({ success: true });
  mocks.parseProjectContent.mockResolvedValue({ id: "opened-project", name: "Film" });
  mocks.activateOpenedProject.mockImplementation(async (...args: unknown[]) => {
    const picked = args[0] as { project: { id: string } };
    mocks.projectState.id = picked.project.id;
  });
  mocks.withUserProjectCreation.mockImplementation(async (fn: () => Promise<unknown>) => fn());
  mocks.fetch.mockResolvedValue({
    ok: true,
    status: 200,
    blob: async () => new Blob(["media"], { type: "video/mp4" }),
  });
  vi.stubGlobal("fetch", mocks.fetch);

  setAndroidPlugin();
  window.location.hash = "#/welcome";
});

afterEach(() => {
  for (const cleanup of cleanups.splice(0)) {
    try {
      cleanup();
    } catch {
      // Best-effort: a cleanup must never mask the test outcome.
    }
  }
  clearNative();
  vi.unstubAllGlobals();
});

describe("initShareIntents (Android share/open-with intake)", () => {
  it("registers no listener on web", async () => {
    clearNative();
    const cleanup = await installShareIntents();

    expect(mocks.addListener).not.toHaveBeenCalled();
    expect(mocks.getPendingIntake).not.toHaveBeenCalled();
    expect(() => cleanup()).not.toThrow();
  });

  it("imports the pending launch batch through convertFileSrc", async () => {
    mocks.getPendingIntake.mockResolvedValue({ files: [INTAKE_FILE] });
    await installShareIntents();

    await vi.waitFor(() => expect(mocks.importMedia).toHaveBeenCalledTimes(1));
    expect(mocks.fetch).toHaveBeenCalledWith(`capacitor-file:${INTAKE_FILE.path}`);
    expect(mocks.saveForReplacement).toHaveBeenCalledWith("existing-project");
    expect(mocks.createNewProject).toHaveBeenCalledWith("New Project");
    expect(mocks.setSection).toHaveBeenCalledWith("media");
    expect(window.location.hash).toBe("#/editor");
    const file = mocks.importMedia.mock.calls[0][0] as File;
    expect(file.name).toBe("clip.mp4");
    expect(file.type).toBe("video/mp4");
    expect(mocks.toastError).not.toHaveBeenCalled();
  });

  it("opens a .oreel share as the project instead of importing it as media", async () => {
    mocks.getPendingIntake.mockResolvedValue({
      files: [{ path: "/cache/intake/film.oreel", name: "film.oreel", mime: "application/vnd.openreel.project+json" }],
    });
    await installShareIntents();

    await vi.waitFor(() => expect(mocks.activateOpenedProject).toHaveBeenCalledTimes(1));
    expect(mocks.fetch).toHaveBeenCalledWith("capacitor-file:/cache/intake/film.oreel");
    // The fetched File's text is parsed as project content, then activated
    // as the project (the services/open-files project entry) with no save
    // target — the intake cache copy is not one.
    expect(mocks.parseProjectContent).toHaveBeenCalledWith("media");
    expect(mocks.activateOpenedProject).toHaveBeenCalledWith({
      project: { id: "opened-project", name: "Film" },
      fileHandle: null,
    });
    expect(mocks.withUserProjectCreation).toHaveBeenCalledTimes(1);
    expect(mocks.skipOnboarding).toHaveBeenCalledWith("user");
    expect(mocks.importMedia).not.toHaveBeenCalled();
    expect(mocks.createNewProject).not.toHaveBeenCalled();
    expect(window.location.hash).toBe("#/editor");
    expect(mocks.toastError).not.toHaveBeenCalled();
  });

  it("imports media shared alongside a project into the opened project", async () => {
    mocks.getPendingIntake.mockResolvedValue({
      files: [
        INTAKE_FILE,
        { path: "/cache/intake/film.json", name: "film.json", mime: "application/json" },
      ],
    });
    await installShareIntents();

    await vi.waitFor(() => expect(mocks.importMedia).toHaveBeenCalledTimes(1));
    expect(mocks.activateOpenedProject).toHaveBeenCalledTimes(1);
    expect(mocks.createNewProject).not.toHaveBeenCalled();
    const file = mocks.importMedia.mock.calls[0][0] as File;
    expect(file.name).toBe("clip.mp4");
    expect(mocks.toastError).not.toHaveBeenCalled();
  });

  it("de-duplicates the retained event against the pending pull", async () => {
    mocks.getPendingIntake.mockResolvedValue({ files: [INTAKE_FILE] });
    await installShareIntents();

    // The retained "intake" event for the same cold-launch batch.
    mocks.listeners.get("intake")?.({ files: [INTAKE_FILE] });
    // A genuinely new share still goes through.
    mocks.listeners.get("intake")?.({
      files: [{ path: "/cache/intake/def-photo.jpg", name: "photo.jpg", mime: "image/jpeg" }],
    });

    await vi.waitFor(() => expect(mocks.importMedia).toHaveBeenCalledTimes(2));
    const names = mocks.importMedia.mock.calls.map((call) => (call[0] as File).name);
    expect(names).toEqual(["clip.mp4", "photo.jpg"]);
  });

  it("toasts and skips a file that cannot be fetched", async () => {
    mocks.getPendingIntake.mockResolvedValue({ files: [INTAKE_FILE] });
    mocks.fetch.mockResolvedValue({ ok: false, status: 404, blob: async () => new Blob([]) });
    await installShareIntents();

    await vi.waitFor(() => expect(mocks.toastError).toHaveBeenCalled());
    expect(mocks.toastError.mock.calls[0][0]).toContain("Could not import");
    expect(mocks.importMedia).not.toHaveBeenCalled();
  });

  it("is idempotent: repeated calls share one registration", async () => {
    vi.resetModules();
    const { initShareIntents } = await import("./share-intent");
    const first = await initShareIntents();
    cleanups.push(first);
    await initShareIntents();

    expect(mocks.addListener).toHaveBeenCalledTimes(1);
    expect(mocks.getPendingIntake).toHaveBeenCalledTimes(1);
  });

  it("removes the listener on cleanup, idempotently", async () => {
    const cleanup = await installShareIntents();
    expect(mocks.listeners.has("intake")).toBe(true);

    cleanup();
    expect(mocks.removes).toHaveLength(1);
    expect(mocks.removes[0]).toHaveBeenCalledTimes(1);

    cleanup();
    expect(mocks.removes[0]).toHaveBeenCalledTimes(1);
  });
});
