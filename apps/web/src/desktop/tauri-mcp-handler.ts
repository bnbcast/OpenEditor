/**
 * Tauri MCP tool-call handler: the Tauri counterpart of the Electron
 * renderer's `window.openreel.mcp.onRequest` registration in `DesktopApp`.
 *
 * Protocol (T6, `apps/desktop-tauri/src-tauri/src/mcp.rs`): for each
 * JSON-RPC `tools/call` the Rust server emits the Tauri event
 * `mcp://tool-call` with payload `{ id, method: "tools/call",
 * params: { name, arguments } }`, blocks its connection thread for up to
 * 120 s, and expects the renderer to reply by invoking the
 * `mcp_respond(id, result)` command. `result` may be an Electron-style
 * bridge envelope `{ ok, result }` / `{ ok: false, error }` (which is
 * what the shared handler returns) — Rust `normalize_tool_result`
 * unwraps it into a ready MCP CallToolResult.
 *
 * This deliberately bypasses the T5 stub in `./tauri-bridge`
 * (`window.openreel.mcp.onRequest`): that stub subscribes to the Electron
 * channel name `openreel:mcp:request`, which the Rust server never emits,
 * and replies with a single `{ callId, ok, result }` object that does not
 * match the Rust `mcp_respond(id, result)` signature. Under Tauri the
 * caller must install this handler *instead of* the
 * `openreel.mcp.onRequest` registration (registering both would execute
 * a tool twice if the stub's event ever started firing).
 *
 * Execution is shared with Electron, not reimplemented: this file only
 * adapts the transport. It calls `registerDesktopMcpHandler` (exported
 * from `./DesktopApp`, the registration `DesktopApp` itself uses) with a
 * fake transport `{ onRequest(cb), respond(id, result) }`. The exact
 * same lazy agent-stack load, `LiveEditorHost` job-runner install,
 * destructive/expensive gating, and `handleMcpBridgeRequest` dispatch in
 * `services/agent/mcp-listener` therefore serve both shells. There is no
 * watch-folder `origin` on this transport (Rust has no such concept), so
 * the confirmation gate applies unless the user's
 * "auto-allow trusted local" MCP setting is on — same as an external
 * Electron MCP client.
 *
 * Fallback: installs only when `window.openreel.__tauri` is set (by
 * `installTauriBridge` in `./tauri-bridge`) and
 * `window.__TAURI__.event.listen` / `window.__TAURI__.core.invoke` are
 * actually present. Everywhere else (web, mobile, Electron, SSR, or a
 * Tauri webview built without the global API) it returns a no-op
 * unsubscribe and never touches `window.__TAURI__`, so the Electron and
 * web paths are unaffected; Rust-side calls then simply time out after
 * 120 s as they do with no renderer listener installed.
 */

import {
  registerDesktopMcpHandler,
  type DesktopMcpBridgeRequest,
  type DesktopMcpBridgeRequestHandler,
  type DesktopMcpBridgeResponse,
} from "./DesktopApp";

/** Tauri event emitted by Rust `mcp.rs` (`MCP_EVENT_TOOL_CALL`) per `tools/call`. */
export const TAURI_MCP_TOOL_CALL_EVENT = "mcp://tool-call" as const;

type Unlisten = () => void;

/**
 * Minimal shape of the Tauri 2 global (`window.__TAURI__`, injected when
 * the shell sets `app.withGlobalTauri`); no `@tauri-apps/api` dependency,
 * mirroring `./tauri-bridge` and `./shell/WindowControls`.
 */
interface TauriGlobal {
  event?: {
    listen?: (
      event: string,
      handler: (event: { event: string; payload: unknown }) => void,
    ) => Promise<Unlisten>;
  };
  core?: {
    invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
  };
}

/**
 * Fake transport handed to the shared handler registration: `onRequest`
 * is where Tauri events are translated into bridge requests, `respond`
 * is the `mcp_respond(id, result)` invoke back to Rust. This is the same
 * shape the Electron preload's `mcp.onRequest` presents, minus the
 * preload's built-in correlation (correlation here is Rust's `id`).
 */
export interface TauriMcpTransport {
  onRequest(handler: DesktopMcpBridgeRequestHandler): Unlisten;
  respond(id: string, result: DesktopMcpBridgeResponse): Promise<unknown>;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

/** Tauri delivers `{ event, payload }`; tolerate a bare payload too (as `./tauri-bridge` does). */
function unwrap(value: unknown): unknown {
  const record = asRecord(value);
  return record && "event" in record && "payload" in record ? record.payload : value;
}

function getTauriGlobal(): TauriGlobal | undefined {
  if (typeof window === "undefined") return undefined;
  return (window as unknown as { __TAURI__?: TauriGlobal }).__TAURI__;
}

/**
 * True only in the Tauri shell: `installTauriBridge` stamps
 * `window.openreel.__tauri = true` on the bridge it installs, which the
 * Electron preload and the web/mobile builds never do. Reading it through
 * a cast because the flag is Tauri-only and absent from the
 * `Window.openreel` type in `types/global.d.ts` (same cast as
 * `./shell/WindowControls`).
 */
export function isTauriOpenReel(): boolean {
  if (typeof window === "undefined") return false;
  const openreel = window.openreel as
    | (typeof window.openreel & { __tauri?: boolean })
    | undefined;
  return Boolean(openreel?.__tauri);
}

/**
 * Maps one Rust `mcp://tool-call` payload
 * (`{ id, method, params: { name, arguments } }`) to the shared bridge
 * request shape (`{ callId, kind, name, args }`). Returns `null` only
 * when there is no usable `id` to correlate a reply with; a missing tool
 * name is passed through so the shared handler's own
 * `{ ok: false, error: "Missing tool name" }` reply reaches Rust instead
 * of the call hanging until timeout. `tools/list` is mapped for
 * completeness even though Rust currently answers it statically and
 * only ever emits `tools/call`.
 */
export function tauriToolCallToBridgeRequest(
  value: unknown,
): { id: string; request: DesktopMcpBridgeRequest } | null {
  const payload = asRecord(unwrap(value));
  if (!payload) return null;
  const id = typeof payload.id === "string" && payload.id ? payload.id : null;
  if (!id) return null;

  if (payload.method === "tools/list") {
    return { id, request: { callId: id, kind: "listTools" } };
  }

  const params = asRecord(payload.params) ?? {};
  const name =
    typeof params.name === "string" && params.name.trim() ? params.name : undefined;
  return {
    id,
    request: {
      callId: id,
      kind: "callTool",
      name,
      // Rust guarantees `arguments` is at least `{}` when the key is
      // absent; a non-object value from a malformed client degrades to
      // `{}` here and fails tool-side validation instead of crashing.
      args: asRecord(params.arguments) ?? {},
    },
  };
}

/**
 * Builds the fake transport over an injected `listen`/`invoke` pair (the
 * install path below passes `window.__TAURI__`'s). Each event is handled
 * concurrently — Rust blocks one thread per call — and every outcome,
 * including a throwing handler (e.g. the lazy agent-stack import
 * failing), is replied to via `mcp_respond` so no call waits out the
 * 120 s Rust timeout for an answer that already failed.
 */
export function createTauriMcpTransport(deps: {
  listen: NonNullable<NonNullable<TauriGlobal["event"]>["listen"]>;
  invoke: NonNullable<NonNullable<TauriGlobal["core"]>["invoke"]>;
}): TauriMcpTransport {
  const transport: TauriMcpTransport = {
    onRequest(handler) {
      let cancelled = false;
      let unlisten: Unlisten | undefined;
      const onToolCall = (event: { event: string; payload: unknown }) => {
        const converted = tauriToolCallToBridgeRequest(event);
        if (!converted) return;
        void (async () => {
          let response: DesktopMcpBridgeResponse;
          try {
            response = await handler(converted.request);
          } catch (error) {
            response = {
              ok: false,
              error: error instanceof Error ? error.message : String(error),
            };
          }
          // The whole `{ ok, result }` / `{ ok: false, error }` envelope
          // is the `result` argument: Rust normalizes it (see header).
          // A failed reply (already timed out / shutting down) is lost
          // either way, so swallow it rather than surfacing an
          // unhandled rejection in the renderer.
          try {
            await transport.respond(converted.id, response);
          } catch {
            // Reply lost; Rust has already timed out or shut down.
          }
        })();
      };
      try {
        deps
          .listen(TAURI_MCP_TOOL_CALL_EVENT, onToolCall)
          .then((fn) => {
            unlisten = fn;
            if (cancelled) {
              try {
                fn();
              } catch {
                // Already gone.
              }
            }
          })
          .catch(() => undefined);
      } catch {
        // Boot-safe like `./tauri-bridge`'s subscriptions: a failed
        // subscribe degrades to a no-op unsubscribe, never a throw.
        return () => undefined;
      }
      return () => {
        cancelled = true;
        try {
          unlisten?.();
        } catch {
          // Already unlistened.
        }
      };
    },
    respond(id, result) {
      return deps.invoke("mcp_respond", { id, result });
    },
  };
  return transport;
}

let installed: Unlisten | null = null;

/**
 * Installs the Tauri MCP handler: subscribes via
 * `window.__TAURI__.event.listen("mcp://tool-call")` and dispatches each
 * call through the same `registerDesktopMcpHandler` registration the
 * Electron bridge uses, replying with
 * `window.__TAURI__.core.invoke("mcp_respond", { id, result })`.
 *
 * No-op (returns a no-op unsubscribe, registers nothing) unless
 * `window.openreel.__tauri` is set and the `__TAURI__` event/invoke
 * functions exist. Idempotent while installed: a second call returns
 * the same unsubscribe instead of registering a second listener that
 * would execute every tool twice. The returned unsubscribe removes the
 * listener and clears the guard, so a remount can install again.
 */
export function installTauriMcpHandler(): Unlisten {
  if (!isTauriOpenReel()) return () => undefined;
  if (installed) return installed;

  const tauri = getTauriGlobal();
  if (typeof tauri?.event?.listen !== "function" || typeof tauri?.core?.invoke !== "function") {
    return () => undefined;
  }

  const transport = createTauriMcpTransport({
    listen: (event, handler) => tauri.event!.listen!(event, handler),
    invoke: (cmd, args) => tauri.core!.invoke!(cmd, args),
  });
  const off = registerDesktopMcpHandler((handler) => transport.onRequest(handler));
  let unlisten: Unlisten = () => undefined;
  unlisten = () => {
    if (installed === unlisten) installed = null;
    off();
  };
  installed = unlisten;
  return unlisten;
}
