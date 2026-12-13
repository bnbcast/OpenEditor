import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import path from "node:path";

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export const MIN_WINDOW_WIDTH = 1024;
export const MIN_WINDOW_HEIGHT = 700;

/** File name inside `userData` holding the persisted editor-window state. */
export const WINDOW_STATE_FILE_NAME = "window-state.json";

/** Debounce window for saves after resize/move/maximize events settle. */
export const WINDOW_STATE_SAVE_DEBOUNCE_MS = 300;

/** Upper bound for a plausible saved dimension (mirrors the Tauri shell). */
const MAX_SANE_DIMENSION = 16384;

/**
 * The editor window opens filling the work area of the display it starts on (the screen minus the
 * menu bar and Dock or taskbar). It is an ordinary window, not macOS full screen, so it stays in the
 * current Space. The minimum size never exceeds a small screen's work area.
 */
export function initialWindowBounds(workArea: Rect): Rect & { minWidth: number; minHeight: number } {
  const width = Math.max(1, Math.floor(workArea.width));
  const height = Math.max(1, Math.floor(workArea.height));
  return {
    x: Math.floor(workArea.x),
    y: Math.floor(workArea.y),
    width,
    height,
    minWidth: Math.min(MIN_WINDOW_WIDTH, width),
    minHeight: Math.min(MIN_WINDOW_HEIGHT, height),
  };
}

/** Persisted editor-window state: NORMAL (unmaximized) bounds + maximized flag. */
export interface WindowState {
  bounds: Rect;
  maximized: boolean;
}

export interface ResolvedWindowBounds extends Rect {
  minWidth: number;
  minHeight: number;
  maximized: boolean;
}

/** `<userData>/window-state.json` */
export function windowStateFilePath(userDataDir: string): string {
  return path.join(userDataDir, WINDOW_STATE_FILE_NAME);
}

function finiteInt(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? Math.floor(value) : null;
}

function parseBounds(value: unknown): Rect | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const { x, y, width, height } = value as Record<string, unknown>;
  const rect = { x: finiteInt(x), y: finiteInt(y), width: finiteInt(width), height: finiteInt(height) };
  if (rect.x === null || rect.y === null || rect.width === null || rect.height === null) return null;
  if (
    rect.width < 1 ||
    rect.width > MAX_SANE_DIMENSION ||
    rect.height < 1 ||
    rect.height > MAX_SANE_DIMENSION
  ) {
    return null;
  }
  return { x: rect.x, y: rect.y, width: rect.width, height: rect.height };
}

/**
 * Validate an untrusted value (parsed JSON or live window geometry) as a
 * `WindowState`. `maximized` defaults to `false` when absent (state files
 * written without it still load); a present non-boolean rejects the value.
 * Returns `null` for anything implausible: non-objects, missing/non-finite
 * fields, or dimensions outside `1..=16384`.
 */
export function parseWindowState(value: unknown): WindowState | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const bounds = parseBounds((value as Record<string, unknown>).bounds);
  if (!bounds) return null;
  const maximized = (value as Record<string, unknown>).maximized;
  if (maximized !== undefined && typeof maximized !== "boolean") return null;
  return { bounds, maximized: maximized ?? false };
}

/** Positive-area overlap with any display rect (full bounds, not work area). */
export function boundsIntersectAnyDisplay(bounds: Rect, displays: readonly Rect[]): boolean {
  return displays.some(
    (d) =>
      bounds.width > 0 &&
      bounds.height > 0 &&
      d.width > 0 &&
      d.height > 0 &&
      bounds.x < d.x + d.width &&
      d.x < bounds.x + bounds.width &&
      bounds.y < d.y + d.height &&
      d.y < bounds.y + bounds.height,
  );
}

/**
 * Initial bounds + maximized flag for a new editor window: the saved NORMAL
 * bounds (with minimum sizes capped to them) when they intersect any
 * currently attached display, otherwise `initialWindowBounds` for the
 * fallback work area. The saved `maximized` flag is kept either way so a
 * window last maximized on an unplugged monitor reopens maximized on a
 * visible one instead of stranding its remembered size off-screen.
 */
export function resolveWindowBounds(
  saved: WindowState | null,
  displays: readonly Rect[],
  fallbackWorkArea: Rect,
): ResolvedWindowBounds {
  if (saved && boundsIntersectAnyDisplay(saved.bounds, displays)) {
    return {
      ...saved.bounds,
      minWidth: Math.min(MIN_WINDOW_WIDTH, saved.bounds.width),
      minHeight: Math.min(MIN_WINDOW_HEIGHT, saved.bounds.height),
      maximized: saved.maximized,
    };
  }
  return { ...initialWindowBounds(fallbackWorkArea), maximized: saved?.maximized ?? false };
}

/**
 * Load persisted state from `file`. Returns `null` (never throws) when the
 * file is missing, unreadable, corrupt JSON, or holds implausible bounds.
 */
export function loadWindowState(file: string): WindowState | null {
  try {
    return parseWindowState(JSON.parse(readFileSync(file, "utf8")) as unknown);
  } catch {
    return null;
  }
}

/**
 * Atomically write `state` to `file` (sibling temp file + rename, as in
 * language-state.ts), creating parent directories as needed. Throws on
 * implausible bounds or IO errors — callers treat persistence as best-effort.
 */
export function saveWindowState(file: string, state: WindowState): void {
  const validated = parseWindowState(state);
  if (!validated) {
    throw new Error(`implausible window bounds: ${JSON.stringify(state.bounds)}`);
  }
  mkdirSync(path.dirname(file), { recursive: true });
  const tmp = `${file}.${process.pid}.tmp`;
  writeFileSync(tmp, JSON.stringify(validated, null, 2), "utf8");
  renameSync(tmp, file);
}

/** Minimal window surface needed for persistence (satisfied by Electron's BrowserWindow). */
export interface PersistableWindow {
  on(event: string, listener: () => void): unknown;
  removeListener?(event: string, listener: () => void): unknown;
  isDestroyed(): boolean;
  isVisible?(): boolean;
  isMaximized(): boolean;
  getBounds(): Rect;
  getNormalBounds(): Rect;
}

export interface WindowStatePersistence {
  /** Save the current state immediately, cancelling any pending debounce. */
  flush(): void;
  /** Remove listeners and cancel any pending save without writing. */
  dispose(): void;
}

/**
 * Persist the window's state to `file`, debounced: resize/move/maximize (and
 * unmaximize) events only reset a timer, and the save runs
 * `WINDOW_STATE_SAVE_DEBOUNCE_MS` after the last event. The saved bounds
 * are the NORMAL bounds (`getNormalBounds()` while maximized,
 * `getBounds()` otherwise) so restoring reproduces the pre-maximize
 * geometry. A final flush runs on `close` so quitting inside the debounce
 * window does not lose the last geometry.
 *
 * Hidden windows that were never shown (e.g. the on-demand MCP editor
 * window) never overwrite the saved state: saves are skipped until the
 * window has been shown at least once (`show` event, or already visible
 * when attached). Saving is best-effort — failures are logged and swallowed
 * so they can never disturb window/event handling.
 */
export function attachWindowStatePersistence(
  win: PersistableWindow,
  file: string,
  debounceMs: number = WINDOW_STATE_SAVE_DEBOUNCE_MS,
): WindowStatePersistence {
  let timer: ReturnType<typeof setTimeout> | null = null;
  let hasBeenShown = false;
  let disposed = false;

  const clearPending = (): void => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  };

  const saveNow = (): void => {
    try {
      if (win.isDestroyed()) return;
      if (!hasBeenShown) {
        if (typeof win.isVisible === "function" && win.isVisible()) {
          hasBeenShown = true;
        } else {
          return;
        }
      }
      const maximized = win.isMaximized();
      const state = parseWindowState({
        bounds: maximized ? win.getNormalBounds() : win.getBounds(),
        maximized,
      });
      if (state) saveWindowState(file, state);
    } catch (error) {
      console.warn("[window-state] save failed:", error);
    }
  };

  const schedule = (): void => {
    if (disposed) return;
    clearPending();
    timer = setTimeout(() => {
      timer = null;
      saveNow();
    }, debounceMs);
  };

  const flush = (): void => {
    if (disposed) return;
    clearPending();
    saveNow();
  };

  const onShow = (): void => {
    hasBeenShown = true;
  };

  const dispose = (): void => {
    if (disposed) return;
    disposed = true;
    clearPending();
    win.removeListener?.("show", onShow);
    win.removeListener?.("resize", schedule);
    win.removeListener?.("move", schedule);
    win.removeListener?.("maximize", schedule);
    win.removeListener?.("unmaximize", schedule);
    win.removeListener?.("close", flush);
    win.removeListener?.("closed", dispose);
  };

  win.on("show", onShow);
  win.on("resize", schedule);
  win.on("move", schedule);
  win.on("maximize", schedule);
  win.on("unmaximize", schedule);
  win.on("close", flush);
  win.on("closed", dispose);

  return { flush, dispose };
}
