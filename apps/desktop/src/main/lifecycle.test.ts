import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

type ReplyListener = (event: { sender: unknown }, payload: unknown) => void;
const handlers = new Map<string, ReplyListener>();
const showMessageBox = vi.fn();
const quit = vi.fn();
const ipcOn = vi.fn((channel: string, listener: ReplyListener) => {
  handlers.set(channel, listener);
});
const ipcRemoveListener = vi.fn((channel: string, listener: ReplyListener) => {
  if (handlers.get(channel) === listener) handlers.delete(channel);
});

vi.mock("electron", () => ({
  app: { quit },
  BrowserWindow: class {},
  dialog: { showMessageBox },
  ipcMain: { on: ipcOn, removeListener: ipcRemoveListener },
}));
vi.mock("../shared/ipc-contract", () => ({
  CHANNELS: {
    lifecycleUnsavedQuery: "openreel:lifecycle:unsavedQuery",
    lifecycleUnsavedReply: "openreel:lifecycle:unsavedReply",
    lifecycleFlush: "openreel:lifecycle:flush",
    lifecycleFlushed: "openreel:lifecycle:flushed",
  },
}));
vi.mock("./language-state", () => ({ nativeT: (source: string) => source }));

const QUERY = "openreel:lifecycle:unsavedQuery";
const REPLY = "openreel:lifecycle:unsavedReply";

function createWindow() {
  const closeHandlers: Array<(event: { preventDefault: () => void }) => void> = [];
  const win = {
    on: (event: string, handler: (event: { preventDefault: () => void }) => void) => {
      if (event === "close") closeHandlers.push(handler);
    },
    webContents: { send: vi.fn() },
    isDestroyed: vi.fn(() => false),
    close: vi.fn(),
  };
  return {
    win,
    triggerClose: () => closeHandlers[0]?.({ preventDefault: vi.fn() }),
  };
}

function replyUnsaved(win: ReturnType<typeof createWindow>["win"], payload: unknown): void {
  handlers.get(REPLY)?.({ sender: win.webContents }, payload);
}

describe("attachUnsavedGuard", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    handlers.clear();
    quit.mockClear();
    showMessageBox.mockReset();
    showMessageBox.mockResolvedValue({ response: 2 }); // Cancel
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("prompts instead of silently closing when the renderer never replies", async () => {
    const { attachUnsavedGuard } = await import("./lifecycle");
    const { win, triggerClose } = createWindow();
    attachUnsavedGuard(win as never);

    triggerClose();
    expect(win.webContents.send).toHaveBeenCalledWith(QUERY);
    expect(showMessageBox).not.toHaveBeenCalled();

    // Hung renderer: no reply within the query timeout.
    await vi.advanceTimersByTimeAsync(1500);

    expect(showMessageBox).toHaveBeenCalledOnce();
    expect(showMessageBox.mock.calls[0]?.[1]?.type).toBe("warning");
    expect(win.close).not.toHaveBeenCalled(); // Cancelled: window stays open.
  });

  it("closes without prompting when the renderer replies clean", async () => {
    const { attachUnsavedGuard } = await import("./lifecycle");
    const { win, triggerClose } = createWindow();
    attachUnsavedGuard(win as never);

    triggerClose();
    replyUnsaved(win, false);
    await vi.advanceTimersByTimeAsync(0);

    expect(showMessageBox).not.toHaveBeenCalled();
    expect(win.close).toHaveBeenCalledOnce();
    expect(quit).not.toHaveBeenCalled();
  });

  it("treats a rejecting dialog as cancel and resets an in-progress quit", async () => {
    const { attachUnsavedGuard, markQuitting } = await import("./lifecycle");
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => undefined);
    const { win, triggerClose } = createWindow();
    attachUnsavedGuard(win as never);
    markQuitting();
    showMessageBox.mockRejectedValue(new Error("dialog boom"));

    triggerClose();
    replyUnsaved(win, true);
    await vi.advanceTimersByTimeAsync(0);

    expect(win.close).not.toHaveBeenCalled();
    expect(quit).not.toHaveBeenCalled();

    // quitting was reset, so a later clean close closes the window
    // rather than quitting the app.
    triggerClose();
    replyUnsaved(win, false);
    await vi.advanceTimersByTimeAsync(0);

    expect(win.close).toHaveBeenCalledOnce();
    expect(quit).not.toHaveBeenCalled();
    errorSpy.mockRestore();
  });
});
