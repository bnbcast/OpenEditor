import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  WINDOW_STATE_SAVE_DEBOUNCE_MS,
  attachWindowStatePersistence,
  boundsIntersectAnyDisplay,
  initialWindowBounds,
  loadWindowState,
  parseWindowState,
  resolveWindowBounds,
  saveWindowState,
  windowStateFilePath,
  type PersistableWindow,
  type Rect,
} from "./window-bounds";

describe("initialWindowBounds", () => {
  it("fills the display's work area", () => {
    expect(initialWindowBounds({ x: 0, y: 25, width: 1728, height: 1092 })).toEqual({
      x: 0,
      y: 25,
      width: 1728,
      height: 1092,
      minWidth: 1024,
      minHeight: 700,
    });
  });

  it("fills a secondary display at a negative origin", () => {
    const b = initialWindowBounds({ x: -2560, y: -300, width: 2560, height: 1415 });
    expect(b).toMatchObject({ x: -2560, y: -300, width: 2560, height: 1415 });
  });

  it("keeps the minimum size within a small screen", () => {
    const b = initialWindowBounds({ x: 0, y: 0, width: 1000.6, height: 640.2 });
    expect(b).toMatchObject({ width: 1000, height: 640, minWidth: 1000, minHeight: 640 });
  });
});

describe("parseWindowState", () => {
  it("accepts a well-formed state and floors fractional values", () => {
    expect(
      parseWindowState({ bounds: { x: -120.9, y: 30.2, width: 1440.7, height: 810.1 }, maximized: true }),
    ).toEqual({ bounds: { x: -121, y: 30, width: 1440, height: 810 }, maximized: true });
  });

  it("defaults maximized to false when absent", () => {
    expect(parseWindowState({ bounds: { x: 1, y: 2, width: 800, height: 600 } })).toEqual({
      bounds: { x: 1, y: 2, width: 800, height: 600 },
      maximized: false,
    });
  });

  it("rejects non-objects and missing bounds", () => {
    expect(parseWindowState(null)).toBeNull();
    expect(parseWindowState(undefined)).toBeNull();
    expect(parseWindowState("window")).toBeNull();
    expect(parseWindowState([])).toBeNull();
    expect(parseWindowState({ maximized: true })).toBeNull();
    expect(parseWindowState({ bounds: null })).toBeNull();
  });

  it("rejects implausible dimensions and non-finite or non-numeric fields", () => {
    const withBounds = (bounds: unknown) => parseWindowState({ bounds, maximized: false });
    expect(withBounds({ x: 0, y: 0, width: 0, height: 600 })).toBeNull();
    expect(withBounds({ x: 0, y: 0, width: 800, height: -1 })).toBeNull();
    expect(withBounds({ x: 0, y: 0, width: 16385, height: 600 })).toBeNull();
    expect(withBounds({ x: Number.NaN, y: 0, width: 800, height: 600 })).toBeNull();
    expect(withBounds({ x: 0, y: Number.POSITIVE_INFINITY, width: 800, height: 600 })).toBeNull();
    expect(withBounds({ x: "10", y: 0, width: 800, height: 600 })).toBeNull();
    expect(withBounds({ x: 0, y: 0, width: 800 })).toBeNull();
  });

  it("rejects a non-boolean maximized flag", () => {
    const bounds = { x: 0, y: 0, width: 800, height: 600 };
    expect(parseWindowState({ bounds, maximized: "yes" })).toBeNull();
    expect(parseWindowState({ bounds, maximized: 1 })).toBeNull();
    expect(parseWindowState({ bounds, maximized: null })).toBeNull();
  });
});

describe("boundsIntersectAnyDisplay", () => {
  const displays: Rect[] = [
    { x: 0, y: 0, width: 1920, height: 1080 },
    { x: -1920, y: 0, width: 1920, height: 1080 },
  ];

  it("detects overlap, including on a negative-origin secondary display", () => {
    expect(boundsIntersectAnyDisplay({ x: 100, y: 50, width: 800, height: 600 }, displays)).toBe(true);
    expect(boundsIntersectAnyDisplay({ x: -500, y: 10, width: 400, height: 300 }, displays)).toBe(true);
    // Partially off-screen still intersects.
    expect(boundsIntersectAnyDisplay({ x: 1800, y: 50, width: 800, height: 600 }, displays)).toBe(true);
  });

  it("rejects disjoint, edge-touching, and degenerate rects", () => {
    expect(boundsIntersectAnyDisplay({ x: 5000, y: 5000, width: 800, height: 600 }, displays)).toBe(false);
    expect(boundsIntersectAnyDisplay({ x: 1920, y: 0, width: 100, height: 100 }, displays)).toBe(false);
    expect(boundsIntersectAnyDisplay({ x: 0, y: 1080, width: 100, height: 100 }, displays)).toBe(false);
    expect(boundsIntersectAnyDisplay({ x: 0, y: 0, width: 800, height: 600 }, [])).toBe(false);
  });
});

describe("resolveWindowBounds", () => {
  const displays: Rect[] = [
    { x: 0, y: 0, width: 1920, height: 1080 },
    { x: -1920, y: 0, width: 1920, height: 1080 },
  ];
  const workArea: Rect = { x: 0, y: 25, width: 1920, height: 1055 };

  it("restores saved bounds that intersect a connected display", () => {
    expect(
      resolveWindowBounds(
        { bounds: { x: -1000, y: 80, width: 1400, height: 900 }, maximized: true },
        displays,
        workArea,
      ),
    ).toEqual({ x: -1000, y: 80, width: 1400, height: 900, minWidth: 1024, minHeight: 700, maximized: true });
  });

  it("caps the minimum size to small saved bounds", () => {
    const resolved = resolveWindowBounds(
      { bounds: { x: 10, y: 10, width: 800, height: 600 }, maximized: false },
      displays,
      workArea,
    );
    expect(resolved).toMatchObject({ width: 800, height: 600, minWidth: 800, minHeight: 600, maximized: false });
  });

  it("falls back to the work area for off-screen saved bounds, keeping the maximized flag", () => {
    expect(
      resolveWindowBounds(
        { bounds: { x: 5000, y: 5000, width: 1400, height: 900 }, maximized: true },
        displays,
        workArea,
      ),
    ).toEqual({ x: 0, y: 25, width: 1920, height: 1055, minWidth: 1024, minHeight: 700, maximized: true });
  });

  it("falls back to the work area with no saved state or no known displays", () => {
    expect(resolveWindowBounds(null, displays, workArea)).toEqual({
      ...initialWindowBounds(workArea),
      maximized: false,
    });
    expect(
      resolveWindowBounds({ bounds: { x: 10, y: 10, width: 800, height: 600 }, maximized: false }, [], workArea),
    ).toMatchObject({ x: 0, y: 25, width: 1920, height: 1055, maximized: false });
  });
});

describe("load/save window state", () => {
  let dir: string;
  let file: string;

  beforeEach(() => {
    dir = mkdtempSync(path.join(os.tmpdir(), "openreel-window-state-"));
    file = windowStateFilePath(dir);
  });

  afterEach(() => {
    rmSync(dir, { recursive: true, force: true });
  });

  it("resolves the state path inside userData", () => {
    expect(windowStateFilePath(path.join(dir, "userData"))).toBe(path.join(dir, "userData", "window-state.json"));
  });

  it("round-trips through disk with the documented JSON shape", () => {
    const state = { bounds: { x: -120, y: 30, width: 1440, height: 810 }, maximized: true };
    saveWindowState(file, state);
    expect(loadWindowState(file)).toEqual(state);
    expect(JSON.parse(readFileSync(file, "utf8"))).toEqual(state);
    // Atomic write: no sibling temp file is left behind.
    expect(existsSync(`${file}.${process.pid}.tmp`)).toBe(false);
  });

  it("creates missing parent directories", () => {
    const nested = path.join(dir, "nested", "window-state.json");
    saveWindowState(nested, { bounds: { x: 0, y: 0, width: 1024, height: 700 }, maximized: false });
    expect(loadWindowState(nested)?.bounds.width).toBe(1024);
  });

  it("loads a missing file as null", () => {
    expect(loadWindowState(file)).toBeNull();
    expect(loadWindowState(path.join(dir, "does-not-exist.json"))).toBeNull();
  });

  it("loads corrupt JSON and implausible bounds as null", () => {
    writeFileSync(file, "{not json", "utf8");
    expect(loadWindowState(file)).toBeNull();
    writeFileSync(file, JSON.stringify({ bounds: { x: 0, y: 0, width: 0, height: 600 } }), "utf8");
    expect(loadWindowState(file)).toBeNull();
  });

  it("rejects implausible bounds on save without writing", () => {
    expect(() => saveWindowState(file, { bounds: { x: 0, y: 0, width: 0, height: 600 }, maximized: false })).toThrow();
    expect(existsSync(file)).toBe(false);
  });
});

/** Minimal PersistableWindow fake: event registry + mutable geometry/visibility. */
class FakeWindow implements PersistableWindow {
  bounds: Rect = { x: 0, y: 0, width: 1600, height: 900 };
  normalBounds: Rect = { x: 0, y: 0, width: 1600, height: 900 };
  maximized = false;
  visible = false;
  destroyed = false;
  private listeners = new Map<string, Set<() => void>>();

  on(event: string, listener: () => void): this {
    const set = this.listeners.get(event) ?? new Set<() => void>();
    set.add(listener);
    this.listeners.set(event, set);
    return this;
  }

  removeListener(event: string, listener: () => void): this {
    this.listeners.get(event)?.delete(listener);
    return this;
  }

  emit(event: string): void {
    for (const listener of [...(this.listeners.get(event) ?? [])]) listener();
  }

  show(): void {
    this.visible = true;
    this.emit("show");
  }

  isDestroyed(): boolean {
    return this.destroyed;
  }

  isVisible(): boolean {
    return this.visible;
  }

  isMaximized(): boolean {
    return this.maximized;
  }

  getBounds(): Rect {
    return { ...this.bounds };
  }

  getNormalBounds(): Rect {
    return { ...this.normalBounds };
  }
}

describe("attachWindowStatePersistence", () => {
  let dir: string;
  let file: string;

  beforeEach(() => {
    vi.useFakeTimers();
    dir = mkdtempSync(path.join(os.tmpdir(), "openreel-window-state-"));
    file = windowStateFilePath(dir);
  });

  afterEach(() => {
    vi.useRealTimers();
    rmSync(dir, { recursive: true, force: true });
  });

  it("debounces resize/move saves and persists the latest bounds", () => {
    const win = new FakeWindow();
    attachWindowStatePersistence(win, file);
    win.show();

    win.bounds = { x: 10, y: 10, width: 1200, height: 800 };
    win.emit("move");
    vi.advanceTimersByTime(WINDOW_STATE_SAVE_DEBOUNCE_MS - 1);
    expect(loadWindowState(file)).toBeNull();

    // A further event inside the window resets the debounce.
    win.bounds = { x: 40, y: 60, width: 1300, height: 850 };
    win.emit("resize");
    vi.advanceTimersByTime(WINDOW_STATE_SAVE_DEBOUNCE_MS - 1);
    expect(loadWindowState(file)).toBeNull();

    vi.advanceTimersByTime(1);
    expect(loadWindowState(file)).toEqual({
      bounds: { x: 40, y: 60, width: 1300, height: 850 },
      maximized: false,
    });
  });

  it("stores normal bounds with maximized=true while maximized", () => {
    const win = new FakeWindow();
    attachWindowStatePersistence(win, file);
    win.show();

    win.normalBounds = { x: 100, y: 80, width: 1400, height: 900 };
    win.bounds = { x: 0, y: 0, width: 1920, height: 1040 };
    win.maximized = true;
    win.emit("maximize");
    vi.advanceTimersByTime(WINDOW_STATE_SAVE_DEBOUNCE_MS);

    expect(loadWindowState(file)).toEqual({
      bounds: { x: 100, y: 80, width: 1400, height: 900 },
      maximized: true,
    });
  });

  it("skips hidden never-shown windows until they are first shown", () => {
    const win = new FakeWindow();
    attachWindowStatePersistence(win, file);

    win.bounds = { x: 5, y: 5, width: 1111, height: 777 };
    win.emit("resize");
    win.emit("move");
    vi.advanceTimersByTime(WINDOW_STATE_SAVE_DEBOUNCE_MS * 2);
    expect(loadWindowState(file)).toBeNull();

    // Brought forward later (e.g. the on-demand MCP window): saves now flow.
    win.show();
    win.emit("resize");
    vi.advanceTimersByTime(WINDOW_STATE_SAVE_DEBOUNCE_MS);
    expect(loadWindowState(file)).toEqual({
      bounds: { x: 5, y: 5, width: 1111, height: 777 },
      maximized: false,
    });
  });

  it("saves windows already visible at attach time without a show event", () => {
    const win = new FakeWindow();
    win.visible = true;
    attachWindowStatePersistence(win, file);

    win.bounds = { x: 20, y: 20, width: 1024, height: 700 };
    win.emit("move");
    vi.advanceTimersByTime(WINDOW_STATE_SAVE_DEBOUNCE_MS);
    expect(loadWindowState(file)?.bounds).toEqual({ x: 20, y: 20, width: 1024, height: 700 });
  });

  it("flushes on close, and dispose() cancels pending saves and listeners", () => {
    const win = new FakeWindow();
    const persistence = attachWindowStatePersistence(win, file);
    win.show();

    win.bounds = { x: 1, y: 2, width: 1200, height: 800 };
    win.emit("resize");
    win.emit("close");
    expect(loadWindowState(file)?.bounds).toEqual({ x: 1, y: 2, width: 1200, height: 800 });

    win.bounds = { x: 9, y: 9, width: 900, height: 650 };
    win.emit("resize");
    persistence.dispose();
    vi.advanceTimersByTime(WINDOW_STATE_SAVE_DEBOUNCE_MS * 2);
    expect(loadWindowState(file)?.bounds).toEqual({ x: 1, y: 2, width: 1200, height: 800 });
  });
});
