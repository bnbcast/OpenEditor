import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

/**
 * `useAndroidBackButton` is not a React hook despite the `use` prefix: it is a
 * plain async installer returning a cleanup, so it is called directly (no
 * renderHook). It only touches Capacitor/stores via dynamic imports after
 * `isNativeAndroid()` passes, and keeps module-level singleton state
 * (`activeCleanup` / `installInFlight`), so each install below re-imports the
 * module fresh (`vi.resetModules()` + dynamic import) and every returned
 * cleanup is run in `afterEach` to avoid leaking registrations between tests.
 *
 * `@capacitor/splash-screen` is mocked too: `install()` always dynamic-imports
 * it to hide the splash screen, and the real plugin would try to talk to the
 * native bridge that only exists as a `window.Capacitor` stub here.
 */

type AnyListener = (payload?: { isActive: boolean }) => Promise<void>;

const mocks = vi.hoisted(() => ({
  listeners: new Map<string, AnyListener>(),
  removes: [] as Array<ReturnType<typeof vi.fn>>,
  addListener: vi.fn(),
  exitApp: vi.fn(),
  splashHide: vi.fn(),
  uiGetState: vi.fn(),
  projectGetState: vi.fn(),
  closeModal: vi.fn(),
  forceSave: vi.fn(),
  activeModal: null as string | null,
}));

// Factory capturing every registered listener + the `exitApp` mock. Both the
// named and default exports are provided because the SUT accepts either.
vi.mock("@capacitor/app", () => ({
  App: { addListener: mocks.addListener, exitApp: mocks.exitApp },
  default: { addListener: mocks.addListener, exitApp: mocks.exitApp },
}));
vi.mock("@capacitor/splash-screen", () => ({
  SplashScreen: { hide: mocks.splashHide },
  default: { hide: mocks.splashHide },
}));
// Same specifiers the SUT dynamic-imports ("../stores/…"), stubbed with a
// `getState()` so each back press reads the current test-controlled state.
vi.mock("../stores/ui-store", () => ({
  useUIStore: { getState: mocks.uiGetState },
}));
vi.mock("../stores/project-store", () => ({
  useProjectStore: { getState: mocks.projectGetState },
}));

type CapacitorWindow = { Capacitor?: { getPlatform: () => string } };

function setAndroidNative(): void {
  (window as unknown as CapacitorWindow).Capacitor = { getPlatform: () => "android" };
}

function clearNative(): void {
  delete (window as unknown as CapacitorWindow).Capacitor;
}

const cleanups: Array<() => void> = [];

async function installBackButton(): Promise<() => void> {
  vi.resetModules();
  const { useAndroidBackButton } = await import("./useAndroidBackButton");
  const cleanup = await useAndroidBackButton();
  cleanups.push(cleanup);
  return cleanup;
}

async function pressBackButton(): Promise<void> {
  const listener = mocks.listeners.get("backButton");
  expect(listener, "expected a backButton listener to be registered").toBeTypeOf("function");
  await listener?.();
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.listeners.clear();
  mocks.removes.length = 0;
  mocks.activeModal = null;

  mocks.addListener.mockImplementation(async (...args: unknown[]) => {
    const [eventName, listener] = args as [string, AnyListener];
    mocks.listeners.set(eventName, listener);
    const remove = vi.fn().mockResolvedValue(undefined);
    mocks.removes.push(remove);
    return { remove };
  });
  mocks.exitApp.mockResolvedValue(undefined);
  mocks.splashHide.mockResolvedValue(undefined);
  mocks.forceSave.mockResolvedValue(undefined);
  mocks.uiGetState.mockImplementation(() => ({
    activeModal: mocks.activeModal,
    closeModal: mocks.closeModal,
  }));
  mocks.projectGetState.mockImplementation(() => ({ forceSave: mocks.forceSave }));

  setAndroidNative();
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
});

describe("useAndroidBackButton (Android back button)", () => {
  it("closes the active modal and consumes the press", async () => {
    mocks.activeModal = "export";
    // Editor route proves the modal takes priority over the editor branch.
    window.location.hash = "#/editor";
    await installBackButton();

    await pressBackButton();

    expect(mocks.closeModal).toHaveBeenCalledTimes(1);
    expect(mocks.forceSave).not.toHaveBeenCalled();
    expect(mocks.exitApp).not.toHaveBeenCalled();
    expect(window.location.hash).toBe("#/editor");
  });

  it("force-saves then navigates to #/recent from the editor route", async () => {
    window.location.hash = "#/editor";
    await installBackButton();

    await pressBackButton();

    expect(mocks.forceSave).toHaveBeenCalledTimes(1);
    expect(window.location.hash).toBe("#/recent");
    expect(mocks.closeModal).not.toHaveBeenCalled();
    expect(mocks.exitApp).not.toHaveBeenCalled();
  });

  it("stays on the editor route when the force-save fails", async () => {
    mocks.forceSave.mockRejectedValueOnce(new Error("storage full"));
    window.location.hash = "#/editor";
    await installBackButton();

    await pressBackButton();

    expect(mocks.forceSave).toHaveBeenCalledTimes(1);
    expect(window.location.hash).toBe("#/editor");
    expect(mocks.exitApp).not.toHaveBeenCalled();
  });

  it("navigates to #/welcome from a non-editor, non-welcome route", async () => {
    window.location.hash = "#/recent";
    await installBackButton();

    await pressBackButton();

    expect(window.location.hash).toBe("#/welcome");
    expect(mocks.forceSave).not.toHaveBeenCalled();
    expect(mocks.exitApp).not.toHaveBeenCalled();
  });

  it("exits the app from the welcome route", async () => {
    window.location.hash = "#/welcome";
    await installBackButton();

    await pressBackButton();

    expect(mocks.exitApp).toHaveBeenCalledTimes(1);
    expect(mocks.closeModal).not.toHaveBeenCalled();
    expect(mocks.forceSave).not.toHaveBeenCalled();
    expect(window.location.hash).toBe("#/welcome");
  });

  it("registers no listeners on non-native platforms", async () => {
    clearNative();
    const cleanup = await installBackButton();

    expect(mocks.addListener).not.toHaveBeenCalled();
    expect(mocks.listeners.size).toBe(0);
    expect(mocks.splashHide).not.toHaveBeenCalled();
    expect(() => cleanup()).not.toThrow();
  });

  it("removes both listeners on cleanup, idempotently", async () => {
    const cleanup = await installBackButton();
    expect(mocks.listeners.has("backButton")).toBe(true);
    expect(mocks.listeners.has("appStateChange")).toBe(true);

    cleanup();
    expect(mocks.removes).toHaveLength(2);
    for (const remove of mocks.removes) expect(remove).toHaveBeenCalledTimes(1);

    // The SUT guards with a `cleanedUp` flag; a second call must be a no-op.
    cleanup();
    for (const remove of mocks.removes) expect(remove).toHaveBeenCalledTimes(1);
  });
});
