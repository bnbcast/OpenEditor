import {
  LINKED_COMP_CHANNEL,
  compositionWindowHash,
  parseLinkedCompMessage,
  type LinkedCompMessage,
} from "./linked-comp-protocol";

/**
 * Transport between the editor and a linked-composition window.
 *
 * Desktop (Electron): the main process opens the window and relays messages over IPC
 * (`window.openreel.linkedComp`), so the edit reaches the main window's stores
 * through the same bridge as every other desktop feature.
 * Tauri: the Rust shell opens the window and now has a relay hub
 * (`windows_aux.rs` `linked_comp_post`), but messages primarily go over a
 * BroadcastChannel between the same-origin Tauri webviews (T30); the Rust
 * hub is only the fallback when BroadcastChannel is unavailable or throws.
 * Web: a second browser window of the same origin, talking over a BroadcastChannel.
 */
export interface LinkedCompTransport {
  /** Open (or focus) the window for a composition. */
  open(compositionId: string): Promise<{ ok: boolean; message?: string }>;
  post(message: LinkedCompMessage): void;
  subscribe(listener: (message: LinkedCompMessage) => void): () => void;
}

let override: LinkedCompTransport | null = null;

/** Tests inject a transport. */
export function setLinkedCompTransport(transport: LinkedCompTransport | null): void {
  override = transport;
}

function desktopTransport(bridge: NonNullable<NonNullable<Window["openreel"]>["linkedComp"]>): LinkedCompTransport {
  return {
    open: (compositionId) => bridge.open(compositionId),
    post: (message) => bridge.post(message),
    subscribe: (listener) =>
      bridge.onMessage((raw) => {
        const message = parseLinkedCompMessage(raw);
        if (message) listener(message);
      }),
  };
}

function broadcastTransport(): LinkedCompTransport {
  let channel: BroadcastChannel | null = null;
  const get = (): BroadcastChannel | null => {
    if (channel) return channel;
    if (typeof BroadcastChannel === "undefined") return null;
    channel = new BroadcastChannel(LINKED_COMP_CHANNEL);
    return channel;
  };
  return {
    async open(compositionId) {
      if (typeof window === "undefined") return { ok: false, message: "No window is available." };
      const url = `${window.location.origin}${window.location.pathname}${compositionWindowHash(compositionId)}`;
      const opened = window.open(url, `openreel-composition-${compositionId}`, "popup=yes,width=1180,height=780");
      if (!opened) return { ok: false, message: "The browser blocked the composition window. Allow pop-ups for this site and try again." };
      opened.focus();
      return { ok: true };
    },
    post(message) {
      get()?.postMessage(message);
    },
    subscribe(listener) {
      const target = get();
      if (!target) return () => undefined;
      // One channel object per subscriber. Messages posted by this window reach its own subscribers
      // too; the host only acts on editor messages and a window only on host messages, so they are ignored.
      const own = new BroadcastChannel(LINKED_COMP_CHANNEL);
      own.onmessage = (event: MessageEvent) => {
        const message = parseLinkedCompMessage(event.data);
        if (message) listener(message);
      };
      return () => own.close();
    },
  };
}

/** True when `window.openreel` is the Tauri shim (`__tauri`, set only by tauri-bridge.ts), not the Electron preload. */
function isTauriBridge(): boolean {
  if (typeof window === "undefined") return false;
  return (window.openreel as { __tauri?: unknown } | undefined)?.__tauri === true;
}

function tauriTransport(bridge: NonNullable<NonNullable<Window["openreel"]>["linkedComp"]>): LinkedCompTransport {
  const broadcast = broadcastTransport();
  return {
    async open(compositionId) {
      try {
        const opened: unknown = await bridge.open(compositionId);
        if (opened && typeof opened === "object" && (opened as { ok?: unknown }).ok === false) {
          return opened as { ok: boolean; message?: string };
        }
        // Electron resolves { ok: true }; the Tauri Rust command resolves its window label.
        return { ok: true };
      } catch {
        // The bridge command is unavailable in this shell build: same-origin popup fallback.
        return broadcast.open(compositionId);
      }
    },
    // BroadcastChannel stays primary (T30): it is shared by every same-origin
    // webview (tauri://localhost), exactly like the web path. The Rust hub is
    // the Electron-parity fallback only — post/subscribe go through the
    // bridge (`linked_comp_post` in windows_aux.rs, via tauri-bridge.ts)
    // when BroadcastChannel is unavailable or its post/subscribe throws.
    post: (message) => {
      if (typeof BroadcastChannel === "undefined") {
        bridge.post(message);
        return;
      }
      try {
        broadcast.post(message);
      } catch {
        bridge.post(message);
      }
    },
    subscribe: (listener) => {
      const viaBridge = (): (() => void) =>
        bridge.onMessage((raw) => {
          const message = parseLinkedCompMessage(raw);
          if (message) listener(message);
        });
      if (typeof BroadcastChannel === "undefined") return viaBridge();
      try {
        return broadcast.subscribe(listener);
      } catch {
        return viaBridge();
      }
    },
  };
}

export function getLinkedCompTransport(): LinkedCompTransport {
  if (override) return override;
  const bridge = typeof window !== "undefined" ? window.openreel?.linkedComp : undefined;
  if (!bridge) return broadcastTransport();
  return isTauriBridge() ? tauriTransport(bridge) : desktopTransport(bridge);
}
