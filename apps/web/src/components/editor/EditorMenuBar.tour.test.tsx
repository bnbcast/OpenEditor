import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { initLanguage } from "@openreel/i18n";
import { useProjectStore } from "../../stores/project-store";
import { EditorMenuBar } from "./EditorMenuBar";

const state = vi.hoisted(() => ({ phone: false, native: false }));

vi.mock("../../hooks/usePhoneEditor", () => ({ usePhoneEditor: () => state.phone }));
vi.mock("../../native/capacitor-bridge", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../native/capacitor-bridge")>();
  return { ...actual, isNativeMobile: () => state.native };
});

beforeEach(() => {
  state.phone = false;
  state.native = false;
  initLanguage({ storage: localStorage, systemLanguages: ["en-US"] });
  useProjectStore.getState().createNewProject("tour-gating");
});

afterEach(() => {
  cleanup();
});

// TourHost renders null on the phone editor and in the native shell, so the
// Help tour entries must not be offered there (they would dead-end).
async function openHelpMenu() {
  render(<EditorMenuBar onExport={() => {}} onCompress={() => {}} />);
  const help = screen.getByText("Help");
  await act(async () => {
    help.focus();
    fireEvent.keyDown(help, { key: "ArrowDown" });
  });
  // A non-tour entry proves the menu actually opened before we assert on tours.
  expect(await screen.findByRole("menuitem", { name: /Documentation/ })).toBeInTheDocument();
}

describe("EditorMenuBar Help tour entries", () => {
  it("shows both tour entries on desktop", async () => {
    await openHelpMenu();
    expect(screen.getByRole("menuitem", { name: "Editor tour" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Animation & effects tour" })).toBeInTheDocument();
  });

  it("hides both tour entries when the phone editor is active", async () => {
    state.phone = true;
    await openHelpMenu();
    expect(screen.queryByRole("menuitem", { name: "Editor tour" })).toBeNull();
    expect(screen.queryByRole("menuitem", { name: "Animation & effects tour" })).toBeNull();
  });

  it("hides both tour entries in the native mobile shell", async () => {
    state.native = true;
    await openHelpMenu();
    expect(screen.queryByRole("menuitem", { name: "Editor tour" })).toBeNull();
    expect(screen.queryByRole("menuitem", { name: "Animation & effects tour" })).toBeNull();
  });
});
