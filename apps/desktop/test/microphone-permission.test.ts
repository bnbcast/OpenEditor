import { describe, expect, it, vi } from "vitest";

vi.mock("electron", () => ({
  // Packaged/normal mode by default: handlers must trust only app://openreel. Dev-mode
  // handler cases below flip this flag (and restore it) to exercise !app.isPackaged.
  app: { isPackaged: true },
  shell: { openExternal: vi.fn() },
  systemPreferences: { getMediaAccessStatus: vi.fn(), askForMediaAccess: vi.fn() },
  session: { defaultSession: {} },
}));

import { CHANNELS } from "../src/shared/channels";
import { app, systemPreferences } from "electron";
import {
  decidePermission,
  installMediaPermissionHandlers,
  isTrustedAppOrigin,
  microphoneSettingsUrl,
  readMicrophoneAccessCached,
  resetMicrophoneAccessCache,
} from "../src/main/ipc/microphone";

describe("isTrustedAppOrigin", () => {
  it("trusts only app://openreel by default (packaged/normal mode)", () => {
    expect(isTrustedAppOrigin("app://openreel/index.html")).toBe(true);
    expect(isTrustedAppOrigin("app://openreel")).toBe(true);
    expect(isTrustedAppOrigin("http://localhost:5173/")).toBe(false);
    expect(isTrustedAppOrigin("http://localhost:4173/")).toBe(false);
    expect(isTrustedAppOrigin("http://127.0.0.1:5391")).toBe(false);
    expect(isTrustedAppOrigin("app://evil/index.html")).toBe(false);
    expect(isTrustedAppOrigin("https://example.com/")).toBe(false);
    expect(isTrustedAppOrigin("")).toBe(false);
    expect(isTrustedAppOrigin(undefined)).toBe(false);
    expect(isTrustedAppOrigin(null)).toBe(false);
    expect(isTrustedAppOrigin("not a url")).toBe(false);
  });

  it("trusts the exact loopback dev origins only when allowLoopbackDev is set", () => {
    const dev = { allowLoopbackDev: true };
    expect(isTrustedAppOrigin("app://openreel/index.html", dev)).toBe(true);
    expect(isTrustedAppOrigin("http://localhost:5173/", dev)).toBe(true);
    expect(isTrustedAppOrigin("http://127.0.0.1:5173/", dev)).toBe(true);
    expect(isTrustedAppOrigin("http://localhost:4173/", dev)).toBe(true);
    expect(isTrustedAppOrigin("http://127.0.0.1:4173/preview", dev)).toBe(true);
    expect(isTrustedAppOrigin("http://[::1]:5173/", dev)).toBe(true);
    expect(isTrustedAppOrigin("http://[::1]:4173/", dev)).toBe(true);
  });

  it("refuses every other loopback origin even in dev mode", () => {
    const dev = { allowLoopbackDev: true };
    // Arbitrary ports (the DT5/DUI2 case) and missing/default ports.
    expect(isTrustedAppOrigin("http://127.0.0.1:5391", dev)).toBe(false);
    expect(isTrustedAppOrigin("http://localhost:5391/", dev)).toBe(false);
    expect(isTrustedAppOrigin("http://localhost/", dev)).toBe(false);
    expect(isTrustedAppOrigin("http://127.0.0.1/", dev)).toBe(false);
    // Exact scheme is http: https loopback is not a Vite dev origin.
    expect(isTrustedAppOrigin("https://localhost:5173/", dev)).toBe(false);
    expect(isTrustedAppOrigin("https://127.0.0.1:4173/", dev)).toBe(false);
    // Foreign hosts, lookalike hosts, and credential smuggling.
    expect(isTrustedAppOrigin("http://example.com:5173/", dev)).toBe(false);
    expect(isTrustedAppOrigin("http://localhost:5173@evil.com/", dev)).toBe(false);
    expect(isTrustedAppOrigin("http://user@localhost:5173/", dev)).toBe(false);
    expect(isTrustedAppOrigin("http://localhost.evil.com:5173/", dev)).toBe(false);
    expect(isTrustedAppOrigin("app://evil/index.html", dev)).toBe(false);
    expect(isTrustedAppOrigin("", dev)).toBe(false);
  });
});

describe("decidePermission", () => {
  const base = { requestingUrl: "app://openreel/index.html", micAccess: "granted" as const };

  it("grants a microphone request from the app once the OS allows it", () => {
    expect(decidePermission({ ...base, permission: "media", mediaTypes: ["audio"] })).toBe(true);
  });

  it("refuses the microphone when macOS or Windows privacy settings block it", () => {
    expect(decidePermission({ ...base, permission: "media", mediaTypes: ["audio"], micAccess: "denied" })).toBe(false);
    expect(decidePermission({ ...base, permission: "media", mediaTypes: ["audio"], micAccess: "restricted" })).toBe(false);
  });

  it("does not let a blocked microphone stop a camera-only request", () => {
    expect(decidePermission({ ...base, permission: "media", mediaTypes: ["video"], micAccess: "denied" })).toBe(true);
  });

  it("refuses every request from a foreign origin", () => {
    expect(decidePermission({ ...base, requestingUrl: "https://example.com/", permission: "media", mediaTypes: ["audio"] })).toBe(false);
    expect(decidePermission({ ...base, requestingUrl: "https://example.com/", permission: "clipboard-read" })).toBe(false);
  });

  it("keeps the default grant for the app's own non-media permissions", () => {
    expect(decidePermission({ ...base, permission: "fullscreen" })).toBe(true);
  });

  it("refuses every request from an arbitrary loopback port, media or not", () => {
    const foreignLocal = { requestingUrl: "http://127.0.0.1:5391", micAccess: "granted" as const };
    expect(decidePermission({ ...foreignLocal, permission: "media", mediaTypes: ["audio"] })).toBe(false);
    expect(decidePermission({ ...foreignLocal, permission: "clipboard-read" })).toBe(false);
    // Allowing dev origins does not widen trust to other ports.
    expect(decidePermission({ ...foreignLocal, permission: "media", mediaTypes: ["audio"], allowLoopbackDev: true })).toBe(false);
  });

  it("denies loopback dev origins by default and grants the exact ones only in dev mode", () => {
    const devOrigin = { requestingUrl: "http://localhost:5173/", micAccess: "granted" as const };
    expect(decidePermission({ ...devOrigin, permission: "media", mediaTypes: ["audio"] })).toBe(false);
    expect(decidePermission({ ...devOrigin, permission: "media", mediaTypes: ["audio"], allowLoopbackDev: true })).toBe(true);
    expect(decidePermission({ ...devOrigin, permission: "media", mediaTypes: ["audio"], allowLoopbackDev: true, micAccess: "denied" })).toBe(false);
    expect(decidePermission({ ...devOrigin, requestingUrl: "http://127.0.0.1:4173/", permission: "fullscreen", allowLoopbackDev: true })).toBe(true);
  });

  it("denies an empty requestingUrl instead of inheriting a trusted origin", () => {
    expect(decidePermission({ requestingUrl: "", permission: "media", mediaTypes: ["audio"], micAccess: "granted" })).toBe(false);
    expect(decidePermission({ requestingUrl: "", permission: "fullscreen", micAccess: "granted", allowLoopbackDev: true })).toBe(false);
  });
});

describe("installMediaPermissionHandlers", () => {
  type RequestHandler = (
    _webContents: unknown,
    permission: string,
    callback: (granted: boolean) => void,
    details: { requestingUrl?: string; mediaTypes?: string[] },
  ) => void;
  type CheckHandler = (_webContents: unknown, permission: string, requestingOrigin: string, details: { mediaType?: string }) => boolean;

  const status = vi.mocked(systemPreferences.getMediaAccessStatus);
  const packagedFlag = app as unknown as { isPackaged: boolean };

  function install() {
    let requestHandler!: RequestHandler;
    let checkHandler!: CheckHandler;
    const fakeSession = {
      setPermissionRequestHandler: vi.fn((handler: RequestHandler) => {
        requestHandler = handler;
      }),
      setPermissionCheckHandler: vi.fn((handler: CheckHandler) => {
        checkHandler = handler;
      }),
    };
    installMediaPermissionHandlers(fakeSession as unknown as Parameters<typeof installMediaPermissionHandlers>[0]);
    return { requestHandler, checkHandler };
  }

  // The top-level page here is trusted; it must never lend its origin to an empty/foreign request.
  const webContents = { getURL: () => "app://openreel/index.html" };

  function setup() {
    packagedFlag.isPackaged = true;
    status.mockReset();
    status.mockReturnValue("granted");
    resetMicrophoneAccessCache();
    return install();
  }

  async function requestPermission(handler: RequestHandler, requestingUrl: string | undefined): Promise<boolean> {
    const callback = vi.fn<(granted: boolean) => void>();
    handler(webContents, "media", callback, { requestingUrl, mediaTypes: ["audio"] });
    await vi.waitFor(() => expect(callback).toHaveBeenCalledTimes(1));
    return callback.mock.calls[0][0];
  }

  it("in packaged mode grants app://openreel and refuses loopback and empty requestingUrls", async () => {
    const { requestHandler, checkHandler } = setup();
    try {
      await expect(requestPermission(requestHandler, "app://openreel/index.html")).resolves.toBe(true);
      await expect(requestPermission(requestHandler, "http://localhost:5173/")).resolves.toBe(false);
      await expect(requestPermission(requestHandler, "http://127.0.0.1:5391")).resolves.toBe(false);
      // Empty requestingUrl is denied, not attributed to webContents.getURL() above.
      await expect(requestPermission(requestHandler, "")).resolves.toBe(false);
      await expect(requestPermission(requestHandler, undefined)).resolves.toBe(false);

      resetMicrophoneAccessCache();
      expect(checkHandler(webContents, "media", "app://openreel", { mediaType: "audio" })).toBe(true);
      expect(checkHandler(webContents, "media", "http://localhost:5173", { mediaType: "audio" })).toBe(false);
      expect(checkHandler(webContents, "media", "", { mediaType: "audio" })).toBe(false);
    } finally {
      packagedFlag.isPackaged = true;
    }
  });

  it("in dev mode (!app.isPackaged) grants only the exact loopback dev origins, still denying empty requestingUrls", async () => {
    const { requestHandler, checkHandler } = setup();
    packagedFlag.isPackaged = false;
    try {
      await expect(requestPermission(requestHandler, "http://localhost:5173/")).resolves.toBe(true);
      await expect(requestPermission(requestHandler, "http://127.0.0.1:4173/")).resolves.toBe(true);
      await expect(requestPermission(requestHandler, "http://127.0.0.1:5391")).resolves.toBe(false);
      await expect(requestPermission(requestHandler, "")).resolves.toBe(false);

      resetMicrophoneAccessCache();
      expect(checkHandler(webContents, "media", "http://[::1]:5173", { mediaType: "audio" })).toBe(true);
      expect(checkHandler(webContents, "media", "", { mediaType: "audio" })).toBe(false);
    } finally {
      packagedFlag.isPackaged = true;
    }
  });
});

describe("microphone settings", () => {
  it("deep-links to the privacy pane where one exists", () => {
    expect(microphoneSettingsUrl("darwin")).toContain("Privacy_Microphone");
    expect(microphoneSettingsUrl("win32")).toBe("ms-settings:privacy-microphone");
    expect(microphoneSettingsUrl("linux")).toBeNull();
  });

  it("freezes the channel names the preload bridge uses", () => {
    expect(CHANNELS).toMatchObject({
      microphoneStatus: "openreel:microphone:status",
      microphoneRequest: "openreel:microphone:request",
      microphoneOpenSettings: "openreel:microphone:openSettings",
    });
  });
});

describe("readMicrophoneAccessCached", () => {
  const status = vi.mocked(systemPreferences.getMediaAccessStatus);

  it("asks the OS once inside the window, again after it, and again after a reset", () => {
    resetMicrophoneAccessCache();
    status.mockReset();
    status.mockReturnValue("granted");
    expect(readMicrophoneAccessCached(1000, "darwin")).toBe("granted");
    status.mockReturnValue("denied");
    expect(readMicrophoneAccessCached(1500, "darwin")).toBe("granted");
    expect(status).toHaveBeenCalledTimes(1);
    expect(readMicrophoneAccessCached(4100, "darwin")).toBe("denied");
    expect(status).toHaveBeenCalledTimes(2);
    status.mockReturnValue("granted");
    resetMicrophoneAccessCache();
    expect(readMicrophoneAccessCached(4200, "darwin")).toBe("granted");
    expect(status).toHaveBeenCalledTimes(3);
  });
});
