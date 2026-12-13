import "../../test/install-local-storage-mock";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { GraphicsEngine, TitleEngine } from "@openreel/core";
import { WelcomeScreen } from "./WelcomeScreen";
import { useProjectStore } from "../../stores/project-store";
import { useEngineStore } from "../../stores/engine-store";
import { useUIStore } from "../../stores/ui-store";
import { useOnboardingStore } from "../../stores/onboarding-store";

const mocks = vi.hoisted(() => ({ navigate: vi.fn(), track: vi.fn(), failCreate: false, phone: false }));
vi.mock("../../services/project-creation", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../services/project-creation")>();
  return {
    ...actual,
    createEditorProject: (...args: Parameters<typeof actual.createEditorProject>) =>
      mocks.failCreate ? Promise.reject(new Error("boom")) : actual.createEditorProject(...args),
  };
});
vi.mock("../../hooks/use-router", () => ({
  useRouter: () => ({ navigate: mocks.navigate }),
}));
vi.mock("../../hooks/useEditorPreload", () => ({ useEditorPreload: () => {} }));
vi.mock("../../hooks/usePhoneEditor", () => ({ usePhoneEditor: () => mocks.phone }));
vi.mock("./MobileProjectHome", async () => {
  const React = await import("react");
  return { MobileProjectHome: () => React.createElement("p", null, "Mobile project home") };
});
vi.mock("./TemplateGallery", () => ({ TemplateGallery: () => null }));
vi.mock("./RecentProjects", () => ({ RecentProjects: () => null }));
vi.mock("../../hooks/useAnalytics", () => ({
  useAnalytics: () => ({ track: mocks.track }),
  AnalyticsEvents: { PROJECT_CREATED: "project_created" },
}));

type OpenReelWindow = { openreel?: { platform: "desktop"; appleSiliconDownload?: string } };
const win = window as unknown as OpenReelWindow;

beforeEach(() => {
  vi.clearAllMocks();
  mocks.failCreate = false;
  mocks.phone = false;
  win.openreel = { platform: "desktop" };
  useEngineStore.setState({ titleEngine: new TitleEngine(), graphicsEngine: new GraphicsEngine() });
  useUIStore.setState({ skipWelcomeScreen: false });
  useOnboardingStore.setState({
    status: "unseen",
    skippedBy: undefined,
    openSheet: null,
    bandOpen: false,
    formatChosenProjectId: undefined,
  });
});
afterEach(() => {
  cleanup();
  delete win.openreel;
});

describe("WelcomeScreen first-run band", () => {
  it("offers the native download in the welcome page only on translated Macs", () => {
    const { rerender } = render(<WelcomeScreen />);
    expect(screen.queryByText(/Apple silicon/)).toBeNull();

    const url = "https://github.com/Augani/openreel-video/releases/download/v2.0.0/OpenReel-2.0.0-arm64.dmg";
    win.openreel = { platform: "desktop", appleSiliconDownload: url };
    rerender(<WelcomeScreen />);
    const link = screen.getByRole("link", { name: /Apple silicon/ });
    expect(link).toHaveAttribute("href", url);
    expect(screen.getByTestId("welcome-scroller")).toContainElement(link);
  });

  it("shows the band above the format cards without hiding or renaming them", () => {
    render(<WelcomeScreen />);
    expect(screen.getByRole("group", { name: "Choose how to start" })).toBeInTheDocument();
    for (const label of ["Vertical", "Horizontal", "Square"]) {
      const button = screen.getByRole("button", { name: `Create ${label} project` });
      expect(button).toBeEnabled();
      expect(screen.getByText(label, { exact: true })).toBeInTheDocument();
    }
    expect(screen.getByText("Or just pick a format and start")).toBeInTheDocument();
    // Non-modal: nothing but the screen itself is fixed-position and no dialog is open.
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("does not render the band on the web build", () => {
    delete win.openreel;
    render(<WelcomeScreen />);
    expect(screen.queryByRole("group", { name: "Choose how to start" })).toBeNull();
    expect(screen.queryByText("Or just pick a format and start")).toBeNull();
  });

  it("does not render the band once onboarding is done, and offers Setup instead", () => {
    useOnboardingStore.setState({ status: "done" });
    render(<WelcomeScreen />);
    expect(screen.queryByRole("group", { name: "Choose how to start" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Setup" }));
    expect(useOnboardingStore.getState().bandOpen).toBe(true);
    expect(screen.getByRole("group", { name: "Choose how to start" })).toBeInTheDocument();
  });

  it("clicking a format retires the band as 'format' and marks the format chosen", async () => {
    render(<WelcomeScreen />);
    fireEvent.click(screen.getByRole("button", { name: /Create Horizontal project/ }));
    // Onboarding is retired only once the project exists.
    await waitFor(() => expect(mocks.navigate).toHaveBeenCalledWith("editor"));
    expect(useOnboardingStore.getState()).toMatchObject({ status: "skipped", skippedBy: "format" });
    expect(useOnboardingStore.getState().formatChosenProjectId).toBe(
      useProjectStore.getState().project.id,
    );
  });

  it("keeps onboarding when project creation fails", async () => {
    mocks.failCreate = true;
    render(<WelcomeScreen />);
    fireEvent.click(screen.getByRole("button", { name: /Create Horizontal project/ }));
    expect(await screen.findByText("boom")).toBeInTheDocument();
    expect(useOnboardingStore.getState().status).toBe("unseen");
    expect(useOnboardingStore.getState().formatChosenProjectId).toBeUndefined();
    expect(mocks.navigate).not.toHaveBeenCalled();
  });

  it("honours skipWelcomeScreen only when the band was not re-opened", () => {
    useUIStore.setState({ skipWelcomeScreen: true });
    useOnboardingStore.setState({ status: "done", bandOpen: true });
    render(<WelcomeScreen />);
    expect(mocks.navigate).not.toHaveBeenCalled();
  });

  it("skips to the editor on mount when skipWelcomeScreen was persisted", () => {
    useUIStore.setState({ skipWelcomeScreen: true });
    useOnboardingStore.setState({ status: "done", bandOpen: false });
    render(<WelcomeScreen />);
    expect(mocks.navigate).toHaveBeenCalledWith("editor");
  });

  it("flipping Skip on startup stays on screen, flips aria-checked and persists", async () => {
    localStorage.removeItem("openreel-ui-preferences");
    render(<WelcomeScreen />);
    const sw = screen.getByRole("switch", { name: "Skip on startup" });
    expect(sw).toHaveAttribute("aria-checked", "false");

    fireEvent.click(sw);
    // Regression (S01): the switch must remain mounted and readable after
    // toggling on — it previously unmounted instantly (aria-checked=null).
    await waitFor(() => expect(sw).toHaveAttribute("aria-checked", "true"));
    expect(useUIStore.getState().skipWelcomeScreen).toBe(true);
    expect(mocks.navigate).not.toHaveBeenCalledWith("editor");
    await waitFor(() => {
      const raw = localStorage.getItem("openreel-ui-preferences");
      expect(raw).not.toBeNull();
      expect(JSON.parse(raw!).state.skipWelcomeScreen).toBe(true);
    });

    fireEvent.click(sw);
    await waitFor(() => expect(sw).toHaveAttribute("aria-checked", "false"));
    expect(useUIStore.getState().skipWelcomeScreen).toBe(false);
    await waitFor(() => {
      const raw = localStorage.getItem("openreel-ui-preferences");
      expect(JSON.parse(raw!).state.skipWelcomeScreen).toBe(false);
    });
  });
});

describe("WelcomeScreen Escape to skip", () => {
  // Fire on body (not window) so capture-phase owners (the path band) see the
  // press first, exactly as in a real browser.
  const pressEscape = () => fireEvent.keyDown(document.body, { key: "Escape" });

  it("skips to the editor on Escape from the home view on the web build", () => {
    delete win.openreel;
    render(<WelcomeScreen />);
    // The footer hint that promises this is visible on web (no band, not compact).
    expect(screen.getByText("Esc")).toBeInTheDocument();
    pressEscape();
    expect(mocks.navigate).toHaveBeenCalledTimes(1);
    expect(mocks.navigate).toHaveBeenCalledWith("editor");
    // Web has no onboarding band to retire.
    expect(useOnboardingStore.getState().status).toBe("unseen");
  });

  it("skips to the editor on Escape once onboarding is done on desktop", () => {
    useOnboardingStore.setState({ status: "done" });
    render(<WelcomeScreen />);
    pressEscape();
    expect(mocks.navigate).toHaveBeenCalledWith("editor");
    // Skipping never downgrades a completed onboarding.
    expect(useOnboardingStore.getState().status).toBe("done");
  });

  it("on desktop with the band showing, the first Escape dismisses only the band and the second skips", () => {
    render(<WelcomeScreen />);
    expect(screen.getByRole("group", { name: "Choose how to start" })).toBeInTheDocument();
    pressEscape();
    expect(mocks.navigate).not.toHaveBeenCalled();
    expect(useOnboardingStore.getState()).toMatchObject({ status: "skipped", skippedBy: "user" });
    pressEscape();
    expect(mocks.navigate).toHaveBeenCalledWith("editor");
  });

  it("Escape in a sub-view returns home first; a second Escape skips to the editor", () => {
    delete win.openreel;
    render(<WelcomeScreen />);
    fireEvent.click(screen.getByRole("button", { name: "Browse templates" }));
    expect(screen.getByText("Templates")).toBeInTheDocument();
    pressEscape();
    expect(mocks.navigate).not.toHaveBeenCalledWith("editor");
    pressEscape();
    expect(mocks.navigate).toHaveBeenCalledWith("editor");
  });

  it("does not skip on Escape while a project creation is in flight", async () => {
    delete win.openreel;
    let finish!: () => void;
    const saveSpy = vi
      .spyOn(useProjectStore.getState(), "forceSave")
      .mockImplementationOnce(() => new Promise<void>((resolve) => { finish = resolve; }));
    try {
      render(<WelcomeScreen />);
      fireEvent.click(screen.getByRole("button", { name: /Create Horizontal project/ }));
      await waitFor(() =>
        expect(screen.getByRole("button", { name: "Browse templates" })).toBeDisabled(),
      );
      pressEscape();
      expect(mocks.navigate).not.toHaveBeenCalled();
      await act(async () => finish());
      await waitFor(() => expect(mocks.navigate).toHaveBeenCalledWith("editor"));
    } finally {
      saveSpy.mockRestore();
    }
  });

  it("does not skip on Escape on the phone shell", async () => {
    mocks.phone = true;
    render(<WelcomeScreen />);
    expect(await screen.findByText("Mobile project home")).toBeInTheDocument();
    pressEscape();
    expect(mocks.navigate).not.toHaveBeenCalled();
  });
});
