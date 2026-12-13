import { describe, expect, it, vi, beforeEach } from "vitest";

const handle = vi.fn();
const on = vi.fn();
vi.mock("electron", () => ({
  app: { isPackaged: true, on: vi.fn(), once: vi.fn(), quit: vi.fn() },
  BrowserWindow: { getAllWindows: () => [] },
  ipcMain: { handle },
}));
const mockUpdater: Record<string, unknown> = {
  on,
  checkForUpdates: vi.fn().mockResolvedValue(undefined),
  downloadUpdate: vi.fn(),
  allowPrerelease: false,
};
vi.mock("electron-updater", () => ({ autoUpdater: mockUpdater }));

describe("initAutoUpdater", () => {
  beforeEach(() => {
    handle.mockClear();
    on.mockClear();
  });

  it("is disabled in this fork: never imports or wires electron-updater", async () => {
    const { initAutoUpdater } = await import("./updater");
    initAutoUpdater();
    initAutoUpdater();
    initAutoUpdater();
    await new Promise((r) => setTimeout(r, 20));
    expect(handle).not.toHaveBeenCalled();
    expect(on).not.toHaveBeenCalled();
    expect(mockUpdater.checkForUpdates).not.toHaveBeenCalled();
    expect(mockUpdater.autoDownload).toBeUndefined();
  });

  it("stays disabled even when packaged (no upstream release polling)", async () => {
    const { initAutoUpdater } = await import("./updater");
    initAutoUpdater();
    await new Promise((r) => setTimeout(r, 20));
    expect(handle).not.toHaveBeenCalled();
    expect(mockUpdater.allowPrerelease).toBe(false);
  });
});
