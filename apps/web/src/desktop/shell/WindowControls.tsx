import type { JSX } from "react";
import type React from "react";
import { useEffect, useRef, useState } from "react";
import { Button } from "@openreel/ui";
import { Icon } from "@/icons/Icon";
import { useT } from "@openreel/i18n/react";

/** Minimal shape of the Tauri 2 global window handle (`window.__TAURI__.window.getCurrentWindow()`); no @tauri-apps/api dependency. */
interface TauriWindowHandle {
  minimize(): Promise<void>;
  toggleMaximize(): Promise<void>;
  close(): Promise<void>;
  isMaximized(): Promise<boolean>;
  onResized(handler: () => void): Promise<() => void>;
}

interface TauriGlobal {
  window?: { getCurrentWindow?: () => TauriWindowHandle };
}

/** Flags the Tauri bridge shim may set on `window.openreel`; neither is in the Electron `openreel` type, so read through a cast. */
interface OpenReelTauriFlags {
  __tauri?: boolean;
  win?: { isTauri?: boolean };
}

function getTauriGlobal(): TauriGlobal | undefined {
  if (typeof window === "undefined") return undefined;
  return (window as unknown as { __TAURI__?: TauriGlobal }).__TAURI__;
}

function isTauriShell(): boolean {
  if (typeof window === "undefined") return false;
  const openreel = window.openreel as
    | (typeof window.openreel & OpenReelTauriFlags)
    | undefined;
  if (openreel?.__tauri || openreel?.win?.isTauri) return true;
  return Boolean(getTauriGlobal());
}

function getTauriWindow(): TauriWindowHandle | null {
  const getCurrentWindow = getTauriGlobal()?.window?.getCurrentWindow;
  if (typeof getCurrentWindow !== "function") return null;
  try {
    return getCurrentWindow();
  } catch {
    return null;
  }
}

export function WindowControls({ platform }: { platform: string }): JSX.Element | null {
  const t = useT();
  const [isMaximized, setIsMaximized] = useState(false);
  // The bridge shim installs before first render; resolve the Tauri handle once.
  const tauriWindowRef = useRef<TauriWindowHandle | null | undefined>(undefined);
  if (tauriWindowRef.current === undefined) {
    tauriWindowRef.current = isTauriShell() ? getTauriWindow() : null;
  }
  const tauriWindow = tauriWindowRef.current;
  const api = typeof window !== "undefined" ? window.openreel?.win : undefined;

  useEffect(() => {
    if (!tauriWindow) return;
    const win = tauriWindow;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const refresh = () => {
      void win
        .isMaximized()
        .then((maximized) => {
          if (!disposed) setIsMaximized(maximized);
        })
        .catch(() => undefined);
    };
    refresh();
    void win
      .onResized(refresh)
      .then((unlistenFn) => {
        if (disposed) unlistenFn();
        else unlisten = unlistenFn;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [tauriWindow]);

  // Electron on macOS keeps native traffic lights (`hiddenInset` +
  // `trafficLightPosition` in apps/desktop main), so custom controls stay
  // hidden there. The Tauri shell sets `decorations: false` on every
  // platform (tauri.conf.json), which also removes those native lights on
  // darwin — returning null for every darwin window would leave a macOS
  // Tauri window with no close/minimize/maximize at all. `tauriWindow` is
  // only set when the Tauri bridge/global is present, so render the
  // right-side controls on darwin exactly when running under Tauri.
  if (platform === "darwin" && !tauriWindow) return null;
  if (!tauriWindow && !api) return null;

  const handleMinimize = () => {
    if (tauriWindow) void tauriWindow.minimize().catch(() => undefined);
    else if (api) void api.minimize?.();
  };
  const handleToggleMaximize = () => {
    if (tauriWindow) {
      // Refresh after the toggle as well as on resize, in case no resize event follows.
      void tauriWindow
        .toggleMaximize()
        .then(() => tauriWindow.isMaximized())
        .then(setIsMaximized)
        .catch(() => undefined);
    } else if (api) void api.toggleMaximize?.();
  };
  const handleClose = () => {
    if (tauriWindow) void tauriWindow.close().catch(() => undefined);
    else if (api) void api.close?.();
  };
  // Tauri: icon/label follow live maximized state. Electron: unchanged static glyph + label.
  const maximizeIcon = tauriWindow && !isMaximized ? "square" : "square.on.square";
  const maximizeLabel = tauriWindow && isMaximized ? t("Restore") : t("Maximize");
  // no-drag pair: WebkitAppRegion for Electron, data-tauri-drag-region="false" so a value-aware Tauri drag script does not start a window drag from the buttons inside the surrounding drag-region titlebars.
  return (
    <div className="flex items-center" data-tauri-drag-region="false" style={{ WebkitAppRegion: "no-drag" } as React.CSSProperties}>
      <Button variant="ghost" size="icon-sm" onClick={handleMinimize} type="button" aria-label={t("Minimize")} title={t("Minimize")} className="shrink-0 items-center justify-center rounded-[7px] outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 bg-transparent hover:text-fg grid h-10 w-11 place-items-center text-fg-2 hover:bg-hover">
        {<Icon name="minus" size={14} />}
      </Button>
      <Button variant="ghost" size="icon-sm" onClick={handleToggleMaximize} type="button" aria-label={maximizeLabel} title={maximizeLabel} className="shrink-0 items-center justify-center rounded-[7px] outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 bg-transparent hover:text-fg grid h-10 w-11 place-items-center text-fg-2 hover:bg-hover">
        {<Icon name={maximizeIcon} size={13} />}
      </Button>
      <Button variant="ghost" size="icon-sm" onClick={handleClose} type="button" aria-label={t("Close")} title={t("Close")} className="shrink-0 items-center justify-center rounded-[7px] outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 bg-transparent grid h-10 w-11 place-items-center text-fg-2 hover:bg-red-600 hover:text-white">
        {<Icon name="xmark" size={14} />}
      </Button>
    </div>
  );
}
