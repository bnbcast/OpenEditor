import "../../../test/install-local-storage-mock";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import TourHost from "./TourHost";

const state = vi.hoisted(() => ({ phone: false, native: false }));

vi.mock("../../../hooks/usePhoneEditor", () => ({ usePhoneEditor: () => state.phone }));
vi.mock("../../../native/capacitor-bridge", () => ({ isNativeMobile: () => state.native }));
vi.mock("./SpotlightTour", async () => {
  const React = await import("react");
  return { SpotlightTour: () => React.createElement("div", { "data-testid": "spotlight-tour" }) };
});
vi.mock("./MoGraphTour", async () => {
  const React = await import("react");
  return { MoGraphTour: () => React.createElement("div", { "data-testid": "mograph-tour" }) };
});

beforeEach(() => {
  state.phone = false;
  state.native = false;
});

afterEach(() => {
  cleanup();
});

describe("TourHost phone/native gating", () => {
  it("renders both tours on desktop runtimes", () => {
    render(<TourHost />);
    expect(screen.getByTestId("spotlight-tour")).toBeInTheDocument();
    expect(screen.getByTestId("mograph-tour")).toBeInTheDocument();
  });

  it("renders nothing when the phone editor is active", () => {
    state.phone = true;
    const { container } = render(<TourHost />);
    expect(screen.queryByTestId("spotlight-tour")).toBeNull();
    expect(screen.queryByTestId("mograph-tour")).toBeNull();
    expect(container).toBeEmptyDOMElement();
  });

  it("renders nothing in the native mobile shell", () => {
    state.native = true;
    const { container } = render(<TourHost />);
    expect(screen.queryByTestId("spotlight-tour")).toBeNull();
    expect(screen.queryByTestId("mograph-tour")).toBeNull();
    expect(container).toBeEmptyDOMElement();
  });
});
