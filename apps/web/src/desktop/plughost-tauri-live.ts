/**
 * Tauri transport for live (realtime) plugin inserts — the MessagePort half of
 * `window.openreel.plughost.liveOpen` under the Tauri shell.
 *
 * Electron recap (apps/desktop/src/preload/index.ts, main/ipc/plughost.ts,
 * main/plughost/live-service.ts + live-chain.ts): `liveOpen(args)` only
 * *returns* `{ ok: true, sessionId, pluginLatencyFrames, perPluginLatencyFrames,
 * prefillBlocks, blockFrames, roundTripMs } | { ok: false, kind, message }`
 * (types: apps/web/src/types/global.d.ts `OpenReelPlughostLiveOpenResult`).
 * The audio channel is a side channel: main hands the renderer a real
 * `MessagePort` via a window message (`openreel:plughost-live-port`), the
 * service (apps/web/src/services/live-plugin-inserts.ts `waitForPort`) claims
 * it and passes it to `node.connectHost(port)`. From then on the AudioWorklet
 * speaks to the host over that port:
 *
 *   worklet -> host : { t: "in", epoch, seq, data: Float32Array }  (planar f32)
 *                     { t: "epoch", epoch, seconds } | { t: "idle" }
 *   host -> worklet : { t: "out", epoch, seq, data: Float32Array }
 *                     { t: "status", state: "crashed", reason }
 *
 * Tauri cannot transfer a Rust-side port into a worklet, so this module
 * manufactures the port on the page side instead: `createTauriPlughostLive`
 * returns one end of a real `MessageChannel`. That keeps `connectHost(port)`
 * (which *transfers* the port into the worklet — a fake object would fail
 * structured-clone transfer) working unchanged, while the other end is relayed
 * on the main thread: each worklet block is base64-encoded and sent with
 * `invoke("plughost_live_send", { sessionId, chunkBase64 })` to
 * `apps/desktop-tauri/src-tauri/src/commands/plughost_live.rs`, and processed
 * blocks come back as Tauri events `plughost://<sessionId>/block`
 * (`{ epoch, seq, dataBase64 }`, decoded here back to a `Float32Array`).
 * Helper crashes arrive as `plughost://<sessionId>/status`
 * (`{ state: "crashed", reason }`) and are forwarded as `{ t: "status", ... }`,
 * which is what makes the worklet crossfade to time-aligned dry, exactly as a
 * dead Electron helper does.
 *
 * LATENCY CAVEAT (the honest part): Electron's port goes worklet -> main
 * process directly, never touching the page main thread. Here every block
 * takes worklet -> main-thread port message -> one Tauri `invoke` round trip
 * -> Rust stdin write -> helper -> Tauri event -> main thread -> worklet.
 * That round trip is typically several ms and, unlike Electron, it is subject
 * to main-thread scheduling (GC, rendering). At 256 frames/48 kHz a block is
 * due every ~5.3 ms, so expect underruns (dry fallback) unless the integrator
 * raises `prefillBlocks` (cap 12, see core live-latency) and/or uses 512-frame
 * blocks. Sends are serialised through one promise chain (below) so blocks
 * cannot overtake each other on the way to the helper’s stdin.
 *
 * MULTI-STEP CAVEAT: a chain of N steps repeats that main-thread relay N
 * times per block (worklet -> invoke -> Rust/helper -> event -> main thread ->
 * invoke -> ... -> worklet), so scheduling latency and underrun risk grow
 * with N — Electron's chain pays the inter-helper hops in its main process,
 * never touching the page main thread between helpers. The summed-round-trip
 * prefill below sizes the jitter buffer for the hops, but it is capped
 * (12 blocks, see core live-latency); long chains may still fall back to dry
 * frequently at 128/256-frame blocks.
 *
 * Envelope inside the base64 chunk (frontend <-> Rust only; Rust re-frames it
 * into the helper's binary ORPH protocol, shared/plughost-protocol.ts):
 *   byte 0: kind — 1 = block, 2 = epoch, 3 = idle
 *   block : kind | epoch u32 LE | seq u32 LE | planar float32 LE audio
 *   epoch : kind | epoch u32 LE | seconds f64 LE
 *   idle  : kind
 *
 * Integrator wiring (deliberately NOT done here — this file is the transport):
 * in tauri-bridge.ts, `plughost.liveOpen` should delegate to
 * `openTauriPlughostLive below` instead of a bare `inv("plughost_live_open")`,
 * so the claimed-port flow in live-plugin-inserts.ts works unchanged (this
 * module dispatches the same `openreel:plughost-live-port` window message the
 * preload uses). `liveClose` should call `closeTauriPlughostLive(sessionId)`
 * as well as invoking `plughost_live_close`. For a multi-step session
 * `closeTauriPlughostLive` itself closes every internal Rust session
 * (`<sessionId>-<idx>`, one per step), so the bridge's close of the base id
 * is a harmless no-op on that path — and still the close for a single-step
 * session, whose Rust id *is* the base id. Multi-step racks open one Rust
 * live session per step and relay blocks through them in order on the main
 * thread (see `createTauriPlughostLiveChain`); the public session id handed
 * to the worklet stays the base id.
 */
import type { OpenReelPlughostBridge, OpenReelPlughostLiveOpenResult } from "../types/global";

/** Exact strings Electron's host-service/live-service use for the bypass case. */
export const PLUGHOST_LIVE_UNAVAILABLE_MESSAGE = "no plugin helper is available in this build";

export type TauriPlughostLiveOpenOutcome =
  | OpenReelPlughostLiveOpenResult
  | { ok: false; kind: "unavailable" | "failed"; message: string };

type LiveOpenArgs = Parameters<NonNullable<OpenReelPlughostBridge["liveOpen"]>>[0];

type Unlisten = () => void;
type InvokeFn = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;

interface TauriCoreGlobal {
  core?: { invoke?: InvokeFn };
  event?: { listen?: (event: string, cb: (value: unknown) => void) => Promise<Unlisten> };
}
interface TauriInternalsGlobal {
  invoke?: InvokeFn;
  transformCallback?: (cb: (value: unknown) => void) => number;
}

const getTauriGlobals = (): { core?: TauriCoreGlobal; internals?: TauriInternalsGlobal } => {
  if (typeof window === "undefined") return {};
  const w = window as unknown as { __TAURI__?: TauriCoreGlobal; __TAURI_INTERNALS__?: TauriInternalsGlobal };
  return { core: w.__TAURI__, internals: w.__TAURI_INTERNALS__ };
};

const getInvoke = (): InvokeFn | undefined => {
  const { core, internals } = getTauriGlobals();
  const fn = core?.core?.invoke ?? internals?.invoke;
  return typeof fn === "function" ? fn : undefined;
};

const hasEventApi = (): boolean => {
  const { core, internals } = getTauriGlobals();
  return (
    typeof core?.event?.listen === "function" ||
    (typeof internals?.invoke === "function" && typeof internals?.transformCallback === "function")
  );
};

/**
 * Listen to a Tauri event, mirroring tauri-bridge.ts `sub`: braced
 * `{ event, payload }` deliveries are unwrapped, bare payloads pass through,
 * and a throwing subscriber never breaks the transport. Returns a no-op
 * unsubscribe when no event API exists (callers check `hasEventApi` first).
 */
const listenTauriEvent = (event: string, cb: (payload: unknown) => void): Unlisten => {
  const { core, internals } = getTauriGlobals();
  const deliver = (value: unknown): void => {
    try {
      const payload =
        value && typeof value === "object" && "event" in value && "payload" in value
          ? (value as { payload: unknown }).payload
          : value;
      cb(payload);
    } catch {
      // A throwing consumer must not kill the transport or other listeners.
    }
  };
  try {
    if (typeof core?.event?.listen === "function") {
      let cancelled = false;
      let unlisten: Unlisten | undefined;
      core.event
        .listen(event, deliver)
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
      return () => {
        cancelled = true;
        try {
          unlisten?.();
        } catch {
          // Already unlistened.
        }
      };
    }
    if (typeof internals?.invoke === "function" && typeof internals.transformCallback === "function") {
      let cancelled = false;
      let listenerId: number | undefined;
      const handlerId = internals.transformCallback(deliver);
      internals
        .invoke("plugin:event|listen", { event, handler: handlerId })
        .then((id) => {
          listenerId = typeof id === "number" ? id : undefined;
          if (cancelled && listenerId !== undefined) {
            internals.invoke?.("plugin:event|unlisten", { event: listenerId })?.catch(() => undefined);
          }
        })
        .catch(() => undefined);
      return () => {
        cancelled = true;
        if (listenerId !== undefined) {
          internals.invoke?.("plugin:event|unlisten", { event: listenerId })?.catch(() => undefined);
        }
      };
    }
  } catch {
    // Fall through to the no-op unsubscribe.
  }
  return () => undefined;
};

// ---------------------------------------------------------------------------
// Base64 + envelope helpers (exported for tests / the integrator)
// ---------------------------------------------------------------------------

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(i, i + CHUNK));
  }
  return btoa(binary);
}

export function base64ToBytes(base64: string): Uint8Array {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

/** Envelope kinds; must match `plughost_live.rs` (`KIND_BLOCK`/`KIND_EPOCH`/`KIND_IDLE`). */
export const LIVE_ENVELOPE_BLOCK = 1;
export const LIVE_ENVELOPE_EPOCH = 2;
export const LIVE_ENVELOPE_IDLE = 3;

const viewBytes = (data: Float32Array | ArrayBuffer | ArrayBufferView): Uint8Array => {
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  // Float32Array views arrive here already cloned by the MessagePort; their
  // backing bytes are planar float32 LE on every platform we ship (x86/arm64).
  return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
};

export function encodeLiveBlock(epoch: number, seq: number, data: Float32Array | ArrayBuffer | ArrayBufferView): Uint8Array {
  const audio = viewBytes(data);
  const out = new Uint8Array(9 + audio.byteLength);
  const view = new DataView(out.buffer);
  out[0] = LIVE_ENVELOPE_BLOCK;
  view.setUint32(1, epoch >>> 0, true);
  view.setUint32(5, seq >>> 0, true);
  out.set(audio, 9);
  return out;
}

export function encodeLiveEpoch(epoch: number, seconds: number): Uint8Array {
  const out = new Uint8Array(13);
  const view = new DataView(out.buffer);
  out[0] = LIVE_ENVELOPE_EPOCH;
  view.setUint32(1, epoch >>> 0, true);
  view.setFloat64(5, Number.isFinite(seconds) ? seconds : 0, true);
  return out;
}

export function encodeLiveIdle(): Uint8Array {
  return new Uint8Array([LIVE_ENVELOPE_IDLE]);
}

/** Planar float32 copy of a decoded block (fresh, 4-byte-aligned buffer). */
const bytesToFloat32 = (bytes: Uint8Array): Float32Array => {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return new Float32Array(copy.buffer);
};

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const errorMessage = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** Tauri's missing-command rejection ("Command 'x' not found") means the shell was built without the live commands. */
const isMissingCommand = (error: unknown): boolean => /not found/i.test(errorMessage(error));

// ---------------------------------------------------------------------------
// The shim itself
// ---------------------------------------------------------------------------

/** Session cleanups by session id, so `liveClose` can tear listeners down even though the worklet owns its port end. */
const cleanups = new Map<string, () => void>();

/**
 * Internal per-step Rust session ids of a multi-step shim, registered under
 * the public (base) session id so `closeTauriPlughostLive` can close every
 * step. Absent for single-step shims, whose Rust id is the base id itself and
 * whose close stays the bridge's `plughost_live_close` call, exactly as before.
 */
const liveChainSessionIds = new Map<string, readonly string[]>();

/**
 * Drops a shim's listeners/port and its chain registration WITHOUT closing
 * any Rust session. Used when (re-)creating a shim: Rust re-open already
 * replaced the sessions under the same (internal) ids, so closing them here
 * would kill the sessions just opened. Explicit teardown that closes Rust
 * sessions is `closeTauriPlughostLive`.
 */
const dropTauriPlughostLiveListeners = (sessionId: string): void => {
  const cleanup = cleanups.get(sessionId);
  if (cleanup) {
    cleanups.delete(sessionId);
    cleanup();
  }
  liveChainSessionIds.delete(sessionId);
};

/**
 * Tear down a shim created by `createTauriPlughostLive` /
 * `createTauriPlughostLiveChain` (unlisten + close our port end). For a
 * multi-step shim this also closes every internal per-step Rust session
 * (`<sessionId>-<idx>`); for a single-step shim it closes no Rust session —
 * run it alongside `plughost_live_close` for that path, as before.
 */
export function closeTauriPlughostLive(sessionId: string): void {
  const stepSessionIds = liveChainSessionIds.get(sessionId);
  dropTauriPlughostLiveListeners(sessionId);
  if (!stepSessionIds) return;
  const invoke = getInvoke();
  if (typeof invoke !== "function") return;
  for (const stepSessionId of stepSessionIds) {
    try {
      void Promise.resolve(invoke("plughost_live_close", { sessionId: stepSessionId })).catch(() => undefined);
    } catch {
      // Best effort: an unclosed Rust session times out with its helper pipe.
    }
  }
}

/** Blocks allowed queued behind the serialised invoke chain before new ones are dropped (dry slot, like Electron's queue cap). */
const MAX_QUEUED_SENDS = 64;

/**
 * Creates the host end of one live session and returns the page/worklet end as
 * a real `MessagePort` (see header). The session must already be open in Rust
 * (`plughost_live_open`) — call `openTauriPlughostLive` for the full flow, or
 * create this directly when the bridge opened the session.
 *
 * If the Tauri backend/event API is missing, the returned port immediately
 * reports `{ t: "status", state: "failed", reason: PLUGHOST_LIVE_UNAVAILABLE_MESSAGE }`
 * once the worklet attaches, which crossfades the insert to dry — the port-level
 * equivalent of Electron's `{ ok: false, kind: "unavailable" }` bypass at open.
 */
export function createTauriPlughostLive(sessionId: string): MessagePort {
  if (typeof MessageChannel === "undefined") {
    throw new Error(PLUGHOST_LIVE_UNAVAILABLE_MESSAGE);
  }
  // A re-created session id replaces the previous shim's listeners.
  closeTauriPlughostLive(sessionId);

  const channel = new MessageChannel();
  const pagePort = channel.port1;
  const relayPort = channel.port2;
  const invoke = getInvoke();
  const transportAvailable = typeof invoke === "function" && hasEventApi();

  let closed = false;
  let terminal = false;
  let inFlightSends = 0;
  let sendChain: Promise<void> = Promise.resolve();

  const postStatus = (state: string, reason: string): void => {
    if (closed) return;
    try {
      relayPort.postMessage({ t: "status", state, reason });
    } catch {
      // Port already neutered by a transfer; nothing left to tell.
    }
  };

  const notifyFailure = (reason: string): void => {
    if (terminal || closed) return;
    terminal = true;
    postStatus("failed", reason);
  };

  const enqueueSend = (bytes: Uint8Array, isBlock: boolean): void => {
    if (closed || terminal || typeof invoke !== "function") return;
    if (isBlock && inFlightSends > MAX_QUEUED_SENDS) {
      // The invoke chain is behind realtime; drop rather than grow latency.
      // The worklet's empty slot plays dry and the wet stream resynchronises
      // by seq, mirroring LiveChain's queue-drop behaviour.
      return;
    }
    inFlightSends += 1;
    const chunkBase64 = bytesToBase64(bytes);
    sendChain = sendChain.then(async () => {
      try {
        await invoke("plughost_live_send", { sessionId, chunkBase64 });
      } catch (error) {
        // One failed send ends the session (Electron fails the chain on the
        // first helper error too); the worklet crossfades to dry.
        notifyFailure(
          isMissingCommand(error) ? PLUGHOST_LIVE_UNAVAILABLE_MESSAGE : errorMessage(error),
        );
      } finally {
        inFlightSends -= 1;
      }
    });
  };

  // worklet -> relay: blocks and epoch/idle control, in arrival order.
  relayPort.onmessage = (event: MessageEvent) => {
    if (closed || terminal) return;
    const message = event.data as { t?: unknown; epoch?: unknown; seq?: unknown; seconds?: unknown; data?: unknown };
    if (!isRecord(message) || typeof message.t !== "string") return;
    if (message.t === "in") {
      if (typeof message.epoch !== "number" || typeof message.seq !== "number") return;
      const data = message.data;
      if (!(data instanceof Float32Array) && !(data instanceof ArrayBuffer) && !ArrayBuffer.isView(data)) return;
      enqueueSend(encodeLiveBlock(message.epoch, message.seq, data), true);
    } else if (message.t === "epoch") {
      if (typeof message.epoch !== "number") return;
      const seconds = typeof message.seconds === "number" ? message.seconds : 0;
      enqueueSend(encodeLiveEpoch(message.epoch, seconds), false);
    } else if (message.t === "idle") {
      enqueueSend(encodeLiveIdle(), false);
    }
  };
  relayPort.start();

  // Rust -> worklet: processed blocks, decoded back to planar Float32Array.
  const unlistenBlock = listenTauriEvent(`plughost://${sessionId}/block`, (payload) => {
    if (closed || terminal || !isRecord(payload)) return;
    const { epoch, seq, dataBase64 } = payload;
    if (typeof epoch !== "number" || typeof seq !== "number" || typeof dataBase64 !== "string") return;
    let bytes: Uint8Array;
    try {
      bytes = base64ToBytes(dataBase64);
    } catch {
      return;
    }
    if (bytes.byteLength % 4 !== 0) return;
    try {
      relayPort.postMessage({ t: "out", epoch, seq, data: bytesToFloat32(bytes) });
    } catch {
      // Relay closed underneath us (session torn down); drop the block.
    }
  });

  const unlistenStatus = listenTauriEvent(`plughost://${sessionId}/status`, (payload) => {
    if (closed || !isRecord(payload)) return;
    const state = typeof payload.state === "string" ? payload.state : "crashed";
    const reason = typeof payload.reason === "string" ? payload.reason : undefined;
    terminal = true;
    try {
      relayPort.postMessage({ t: "status", state, ...(reason ? { reason } : {}) });
    } catch {
      // Relay closed underneath us; nothing to report to.
    }
  });

  const cleanup = (): void => {
    closed = true;
    unlistenBlock();
    unlistenStatus();
    try {
      relayPort.onmessage = null;
    } catch {
      // Already closed.
    }
    try {
      relayPort.close();
    } catch {
      // Already closed.
    }
    try {
      pagePort.close();
    } catch {
      // Already transferred/closed in the worklet; close() there is its business.
    }
  };
  cleanups.set(sessionId, cleanup);

  if (!transportAvailable) {
    // No Tauri invoke/event surface under this page: report the bypass on the
    // next tick (the port queues it until the worklet attaches its handler).
    setTimeout(() => notifyFailure(PLUGHOST_LIVE_UNAVAILABLE_MESSAGE), 0);
  }

  return pagePort;
}

/**
 * Creates the host end of a multi-step live chain, mirroring Electron's
 * `LiveChain` (one helper per plugin, audio streamed through them in order):
 * `stepSessionIds` are the per-step Rust session ids, in chain order — the
 * internal `<sessionId>-<idx>` ids `openTauriPlughostLive` opens. Call this
 * directly only when those sessions are already open in Rust; absent the
 * Tauri backend/event API the port reports the same bypass status as the
 * single-step shim once the worklet attaches.
 *
 * Relay (all on the page main thread, inside the manufacture-a-port shim):
 * a worklet block goes to step 0 only; each step's `plughost://<id>/block`
 * event is re-encoded with the same epoch/seq and fed to the next step, and
 * the last step's block is posted to the worklet as `{ t: "out", ... }`.
 * `epoch`/`idle` control messages are broadcast to *every* step (each Rust
 * session tracks epoch/dirty itself), enqueued on each step's own serialised
 * send chain so per-step message order is preserved — a block from a stale
 * epoch that was already in flight is dropped by the next Rust session,
 * exactly as `LiveChain` drops stale blocks. The first step to crash, report
 * a status event, or fail a send ends the chain: the worklet gets one
 * `{ t: "status", state: "crashed" | "failed", reason }` and crossfades to
 * dry, and no further audio is relayed.
 *
 * LATENCY CAVEAT (multi-step): every hop is another main-thread round trip
 * (Tauri event in, `plughost_live_send` invoke out), on top of the single-step
 * caveat in the file header. Electron's inter-helper hops never touch the
 * page main thread; here N steps pay N main-thread relays per block, so
 * expect dry-fallback underruns to grow with chain length unless the summed
 * prefill (below) and/or 512-frame blocks absorb them.
 *
 * Closing is via `closeTauriPlughostLive(sessionId)`, which closes every
 * internal Rust session registered here as well as this shim.
 */
export function createTauriPlughostLiveChain(sessionId: string, stepSessionIds: readonly string[]): MessagePort {
  if (typeof MessageChannel === "undefined") {
    throw new Error(PLUGHOST_LIVE_UNAVAILABLE_MESSAGE);
  }
  if (stepSessionIds.length === 0) {
    throw new Error("a Tauri live chain needs at least one step session");
  }
  // Listener replacement only (see dropTauriPlughostLiveListeners): the Rust
  // sessions under these ids were just (re-)opened by the caller.
  dropTauriPlughostLiveListeners(sessionId);

  const channel = new MessageChannel();
  const pagePort = channel.port1;
  const relayPort = channel.port2;
  const invoke = getInvoke();
  const transportAvailable = typeof invoke === "function" && hasEventApi();
  const sessionIds = [...stepSessionIds];

  let closed = false;
  let terminal = false;
  // One serialised invoke chain per step, as in the single-step shim: blocks
  // cannot overtake each other (or a preceding epoch/idle) on their way into
  // that step's helper stdin, while steps pipeline independently.
  const senders = sessionIds.map(() => ({ inFlightSends: 0, sendChain: Promise.resolve() }));

  const postStatus = (state: string, reason: string): void => {
    if (closed) return;
    try {
      relayPort.postMessage({ t: "status", state, reason });
    } catch {
      // Port already neutered by a transfer; nothing left to tell.
    }
  };

  const notifyFailure = (reason: string): void => {
    if (terminal || closed) return;
    terminal = true;
    postStatus("failed", reason);
  };

  const enqueueSend = (stepIndex: number, bytes: Uint8Array, isBlock: boolean): void => {
    if (closed || terminal || typeof invoke !== "function") return;
    const sender = senders[stepIndex];
    const stepSessionId = sessionIds[stepIndex];
    if (!sender || !stepSessionId) return;
    if (isBlock && sender.inFlightSends > MAX_QUEUED_SENDS) {
      // This step's invoke chain is behind realtime; drop rather than grow
      // latency. The block's seq simply never reaches the worklet (its dry
      // slot plays) and the wet stream resynchronises by seq, mirroring the
      // single-step shim / LiveChain queue-drop behaviour.
      return;
    }
    sender.inFlightSends += 1;
    const chunkBase64 = bytesToBase64(bytes);
    sender.sendChain = sender.sendChain.then(async () => {
      try {
        await invoke("plughost_live_send", { sessionId: stepSessionId, chunkBase64 });
      } catch (error) {
        // One failed send ends the chain (Electron fails the chain on the
        // first helper error too); the worklet crossfades to dry.
        notifyFailure(
          isMissingCommand(error) ? PLUGHOST_LIVE_UNAVAILABLE_MESSAGE : errorMessage(error),
        );
      } finally {
        sender.inFlightSends -= 1;
      }
    });
  };

  const broadcast = (bytes: Uint8Array): void => {
    for (let stepIndex = 0; stepIndex < sessionIds.length; stepIndex += 1) {
      enqueueSend(stepIndex, bytes, false);
    }
  };

  // worklet -> relay: blocks enter step 0; epoch/idle go to every step.
  relayPort.onmessage = (event: MessageEvent) => {
    if (closed || terminal) return;
    const message = event.data as { t?: unknown; epoch?: unknown; seq?: unknown; seconds?: unknown; data?: unknown };
    if (!isRecord(message) || typeof message.t !== "string") return;
    if (message.t === "in") {
      if (typeof message.epoch !== "number" || typeof message.seq !== "number") return;
      const data = message.data;
      if (!(data instanceof Float32Array) && !(data instanceof ArrayBuffer) && !ArrayBuffer.isView(data)) return;
      enqueueSend(0, encodeLiveBlock(message.epoch, message.seq, data), true);
    } else if (message.t === "epoch") {
      if (typeof message.epoch !== "number") return;
      const seconds = typeof message.seconds === "number" ? message.seconds : 0;
      broadcast(encodeLiveEpoch(message.epoch, seconds));
    } else if (message.t === "idle") {
      broadcast(encodeLiveIdle());
    }
  };
  relayPort.start();

  // Rust -> next step / worklet: each step's processed block, decoded back to
  // planar Float32Array and re-encoded unchanged (same epoch/seq) onwards.
  const unlistenBlocks = sessionIds.map((stepSessionId, stepIndex) =>
    listenTauriEvent(`plughost://${stepSessionId}/block`, (payload) => {
      if (closed || terminal || !isRecord(payload)) return;
      const { epoch, seq, dataBase64 } = payload;
      if (typeof epoch !== "number" || typeof seq !== "number" || typeof dataBase64 !== "string") return;
      let bytes: Uint8Array;
      try {
        bytes = base64ToBytes(dataBase64);
      } catch {
        return;
      }
      if (bytes.byteLength % 4 !== 0) return;
      const data = bytesToFloat32(bytes);
      if (stepIndex < sessionIds.length - 1) {
        enqueueSend(stepIndex + 1, encodeLiveBlock(epoch, seq, data), true);
        return;
      }
      try {
        relayPort.postMessage({ t: "out", epoch, seq, data });
      } catch {
        // Relay closed underneath us (session torn down); drop the block.
      }
    }),
  );

  const unlistenStatuses = sessionIds.map((stepSessionId) =>
    listenTauriEvent(`plughost://${stepSessionId}/status`, (payload) => {
      if (closed || terminal || !isRecord(payload)) return;
      const state = typeof payload.state === "string" ? payload.state : "crashed";
      const reason = typeof payload.reason === "string" ? payload.reason : undefined;
      terminal = true;
      try {
        relayPort.postMessage({ t: "status", state, ...(reason ? { reason } : {}) });
      } catch {
        // Relay closed underneath us; nothing to report to.
      }
    }),
  );

  const cleanup = (): void => {
    closed = true;
    for (const unlisten of [...unlistenBlocks, ...unlistenStatuses]) {
      try {
        unlisten();
      } catch {
        // Already gone.
      }
    }
    try {
      relayPort.onmessage = null;
    } catch {
      // Already closed.
    }
    try {
      relayPort.close();
    } catch {
      // Already closed.
    }
    try {
      pagePort.close();
    } catch {
      // Already transferred/closed in the worklet; close() there is its business.
    }
  };
  cleanups.set(sessionId, cleanup);
  liveChainSessionIds.set(sessionId, sessionIds);

  if (!transportAvailable) {
    // No Tauri invoke/event surface under this page: report the bypass on the
    // next tick (the port queues it until the worklet attaches its handler).
    setTimeout(() => notifyFailure(PLUGHOST_LIVE_UNAVAILABLE_MESSAGE), 0);
  }

  return pagePort;
}

// ---------------------------------------------------------------------------
// Open flow: Electron `liveOpen` semantics over Rust live session(s)
// ---------------------------------------------------------------------------

/** Electron's IPC layer caps a live rack at 8 steps (`steps.max(8)` in main/ipc/plughost.ts); mirror it here. */
export const MAX_LIVE_CHAIN_STEPS = 8;

export interface OpenTauriPlughostLiveOptions {
  /**
   * Bundle path for the first step's plugin (the only step on the single-step
   * path); Electron's main resolves this from its scan. On a multi-step open
   * it applies to step 0 only — later steps resolve via `pluginIdPath`.
   */
  readonly pluginPath?: string;
  /** Fallback resolver from plugin id to bundle path (e.g. the bridge's last scan); consulted per step. */
  readonly pluginIdPath?: (pluginId: string) => string | undefined;
}

const numberOr = (value: unknown, fallback: number): number =>
  typeof value === "number" && Number.isFinite(value) ? value : fallback;

const numbersOr = (value: unknown, fallback: number[]): number[] =>
  Array.isArray(value) ? value.filter((item): item is number => typeof item === "number" && Number.isFinite(item)) : fallback;

/** One step's parsed Rust open result (the multi-step path's per-session view). */
interface ParsedRustLiveOpen {
  readonly pluginLatencyFrames: number;
  readonly prefillBlocks: number;
  readonly blockFrames: number;
  readonly roundTripMs: { readonly p50: number; readonly p95: number; readonly max: number };
}

type ParsedRustLiveOpenResult =
  | { readonly ok: true; readonly value: ParsedRustLiveOpen }
  | { readonly ok: false; readonly kind: "unavailable" | "failed"; readonly message: string };

/** Parses one Rust `plughost_live_open` result with the single-step path's unavailable/failed mapping. */
const parseRustLiveOpenResult = (result: unknown, fallbackBlockFrames: number): ParsedRustLiveOpenResult => {
  if (!isRecord(result) || result.available !== true) {
    const kind = isRecord(result) && result.error === "unavailable" ? "unavailable" : "failed";
    const message =
      isRecord(result) && typeof result.message === "string" && result.message
        ? result.message
        : kind === "unavailable"
          ? PLUGHOST_LIVE_UNAVAILABLE_MESSAGE
          : "the plugin host could not open the live session";
    return { ok: false, kind, message };
  }
  const roundTrip: Record<string, unknown> = isRecord(result.roundTripMs) ? result.roundTripMs : {};
  return {
    ok: true,
    value: {
      pluginLatencyFrames: numberOr(result.pluginLatencyFrames, 0),
      prefillBlocks: numberOr(result.prefillBlocks, 2),
      blockFrames: numberOr(result.blockFrames, fallbackBlockFrames),
      roundTripMs: {
        p50: Math.max(0, numberOr(roundTrip.p50, 0)),
        p95: Math.max(0, numberOr(roundTrip.p95, 0)),
        max: Math.max(0, numberOr(roundTrip.max, 0)),
      },
    },
  };
};

// Core live-latency prefill rule (packages/core/src/audio/native-plugin/live/live-latency.ts),
// mirrored here as Rust mirrors it: J = ceil(rtt / blockMs) + 1 + 1 headroom,
// floored at 20 ms of transport, clamped to 2..12 blocks.
const MIN_LIVE_PREFILL_BLOCKS = 2;
const MAX_LIVE_PREFILL_BLOCKS = 12;
const MIN_LIVE_TRANSPORT_MS = 20;

const prefillBlocksForSummedRoundTrip = (summedP95Ms: number, blockFrames: number, sampleRate: number): number => {
  const blockMs = (blockFrames / sampleRate) * 1000;
  if (!Number.isFinite(blockMs) || blockMs <= 0) return MAX_LIVE_PREFILL_BLOCKS;
  const p95Ms = Number.isFinite(summedP95Ms) ? Math.max(0, summedP95Ms) : 0;
  const measured = Math.ceil(p95Ms / blockMs) + 1 + 1;
  const floor = Math.ceil(MIN_LIVE_TRANSPORT_MS / blockMs);
  return Math.max(MIN_LIVE_PREFILL_BLOCKS, Math.min(MAX_LIVE_PREFILL_BLOCKS, Math.max(measured, floor)));
};

/**
 * Multi-step open (2..MAX_LIVE_CHAIN_STEPS steps): one Rust live session per
 * step under the internal ids `<sessionId>-<idx>`, opened sequentially in
 * chain order (Electron opens its helpers one by one too), each with that
 * step's pluginPath/pluginId/state/values and the shared sampleRate /
 * blockFrames — the same invoke shape as the single-step path, automation
 * lanes remaining the Rust-side gap they already are there. If any step
 * fails, every already-opened step is closed again and that step's
 * unavailable/failed verdict is returned; no port is handed over.
 *
 * Aggregation is deliberately conservative because the hops are sequential,
 * so their costs add rather than overlap: plugin latency is the chain sum
 * (core `chainPluginLatencyFrames` rule), roundTripMs sums the per-step
 * p50/p95/max (never averaged, never max-of-steps), and prefillBlocks is
 * sized from the summed p95 by the core rule above, raised to at least the
 * largest per-step prefill Rust returned. The public result keeps the base
 * `sessionId`; the suffixed ids never leave this module except as Rust
 * session ids / Tauri event segments.
 */
async function openTauriPlughostLiveMultiStep(
  args: LiveOpenArgs,
  options: OpenTauriPlughostLiveOptions,
  invoke: InvokeFn,
): Promise<TauriPlughostLiveOpenOutcome> {
  const stepSessionIds = args.steps.map((_, index) => `${args.sessionId}-${index}`);
  const openedSteps: ParsedRustLiveOpen[] = [];
  const openedSessionIds: string[] = [];
  const rollbackOpened = async (): Promise<void> => {
    for (const stepSessionId of openedSessionIds) {
      try {
        await invoke("plughost_live_close", { sessionId: stepSessionId });
      } catch {
        // Best effort: the Rust session times out with its helper pipe anyway.
      }
    }
  };

  for (const [index, step] of args.steps.entries()) {
    const stepSessionId = stepSessionIds[index];
    if (!stepSessionId) continue;
    const pluginPath =
      index === 0
        ? options.pluginPath ?? options.pluginIdPath?.(step.pluginId)
        : options.pluginIdPath?.(step.pluginId);

    let result: unknown;
    try {
      result = await invoke("plughost_live_open", {
        sessionId: stepSessionId,
        ...(pluginPath ? { pluginPath } : {}),
        pluginId: step.pluginId,
        ...(step.state ? { pluginState: step.state } : {}),
        values: { ...step.values },
        sampleRate: args.sampleRate,
        blockFrames: args.blockFrames,
      });
    } catch (error) {
      await rollbackOpened();
      return isMissingCommand(error)
        ? { ok: false, kind: "unavailable", message: PLUGHOST_LIVE_UNAVAILABLE_MESSAGE }
        : { ok: false, kind: "failed", message: errorMessage(error) };
    }

    const parsed = parseRustLiveOpenResult(result, args.blockFrames);
    if (!parsed.ok) {
      await rollbackOpened();
      return { ok: false, kind: parsed.kind, message: parsed.message };
    }
    openedSteps.push(parsed.value);
    openedSessionIds.push(stepSessionId);
  }

  let pluginLatencyFrames = 0;
  for (const opened of openedSteps) {
    if (Number.isFinite(opened.pluginLatencyFrames) && opened.pluginLatencyFrames > 0) {
      pluginLatencyFrames += Math.round(opened.pluginLatencyFrames);
    }
  }
  const roundTripMs = {
    p50: openedSteps.reduce((total, step) => total + step.roundTripMs.p50, 0),
    p95: openedSteps.reduce((total, step) => total + step.roundTripMs.p95, 0),
    max: openedSteps.reduce((total, step) => total + step.roundTripMs.max, 0),
  };
  const blockFrames = (openedSteps[0]?.blockFrames ?? args.blockFrames) as OpenReelPlughostLiveOpenResult["blockFrames"];
  const prefillBlocks = Math.max(
    MIN_LIVE_PREFILL_BLOCKS,
    Math.min(
      MAX_LIVE_PREFILL_BLOCKS,
      Math.max(
        prefillBlocksForSummedRoundTrip(roundTripMs.p95, blockFrames, args.sampleRate),
        openedSteps.reduce((largest, step) => Math.max(largest, step.prefillBlocks), 0),
      ),
    ),
  );
  const open: OpenReelPlughostLiveOpenResult = {
    ok: true,
    sessionId: args.sessionId,
    pluginLatencyFrames,
    perPluginLatencyFrames: openedSteps.map((step) => step.pluginLatencyFrames),
    prefillBlocks,
    blockFrames,
    roundTripMs,
  };

  let port: MessagePort | undefined;
  try {
    port = createTauriPlughostLiveChain(args.sessionId, stepSessionIds);
    window.postMessage({ type: "openreel:plughost-live-port", sessionId: args.sessionId }, "*", [port]);
  } catch (error) {
    if (port) {
      // The chain was created and registered: closing it closes every
      // internal Rust session (all steps are open at this point).
      closeTauriPlughostLive(args.sessionId);
    } else {
      await rollbackOpened();
    }
    return { ok: false, kind: "failed", message: errorMessage(error) };
  }
  return open;
}

/**
 * Opens one live session in Rust and hands the renderer port over exactly the
 * way Electron's preload does (window message `openreel:plughost-live-port`
 * carrying `createTauriPlughostLive(sessionId)`), so the existing
 * `live-plugin-inserts.ts` claim/wait path needs no Tauri branch.
 *
 * Unavailable semantics mirror Electron's host-service: no Tauri backend, a
 * missing `plughost_live_open` command, or Rust answering
 * `error: "unavailable"` all resolve to
 * `{ ok: false, kind: "unavailable", message: "no plugin helper is available in this build" }`,
 * which the live-insert controller already classifies as the bypass/unsupported
 * phase. Other open failures resolve to `kind: "failed"` with the real message.
 *
 * With more than one step this instead opens one Rust session per step under
 * internal ids `<sessionId>-<idx>` (see `openTauriPlughostLiveMultiStep`) and
 * hands over `createTauriPlughostLiveChain`'s port under the same base
 * sessionId; the single-step path below is unchanged.
 */
export async function openTauriPlughostLive(
  args: LiveOpenArgs,
  options: OpenTauriPlughostLiveOptions = {},
): Promise<TauriPlughostLiveOpenOutcome> {
  const invoke = getInvoke();
  if (typeof invoke !== "function") {
    return { ok: false, kind: "unavailable", message: PLUGHOST_LIVE_UNAVAILABLE_MESSAGE };
  }
  if (args.steps.length === 0 || args.steps.length > MAX_LIVE_CHAIN_STEPS) {
    return {
      ok: false,
      kind: "failed",
      message: `a live plugin chain needs between 1 and ${MAX_LIVE_CHAIN_STEPS} steps (got ${args.steps.length})`,
    };
  }
  if (args.steps.length > 1) {
    return openTauriPlughostLiveMultiStep(args, options, invoke);
  }
  const step = args.steps[0];
  const pluginPath = options.pluginPath ?? options.pluginIdPath?.(step.pluginId);

  let result: unknown;
  try {
    result = await invoke("plughost_live_open", {
      sessionId: args.sessionId,
      ...(pluginPath ? { pluginPath } : {}),
      pluginId: step.pluginId,
      ...(step.state ? { pluginState: step.state } : {}),
      values: { ...step.values },
      sampleRate: args.sampleRate,
      blockFrames: args.blockFrames,
    });
  } catch (error) {
    return isMissingCommand(error)
      ? { ok: false, kind: "unavailable", message: PLUGHOST_LIVE_UNAVAILABLE_MESSAGE }
      : { ok: false, kind: "failed", message: errorMessage(error) };
  }

  if (!isRecord(result) || result.available !== true) {
    const kind = isRecord(result) && result.error === "unavailable" ? "unavailable" : "failed";
    const message =
      isRecord(result) && typeof result.message === "string" && result.message
        ? result.message
        : kind === "unavailable"
          ? PLUGHOST_LIVE_UNAVAILABLE_MESSAGE
          : "the plugin host could not open the live session";
    return { ok: false, kind, message };
  }

  const pluginLatencyFrames = numberOr(result.pluginLatencyFrames, 0);
  const open: OpenReelPlughostLiveOpenResult = {
    ok: true,
    sessionId: args.sessionId,
    pluginLatencyFrames,
    perPluginLatencyFrames: numbersOr(result.perPluginLatencyFrames, [pluginLatencyFrames]),
    prefillBlocks: numberOr(result.prefillBlocks, 2),
    blockFrames: (numberOr(result.blockFrames, args.blockFrames) as OpenReelPlughostLiveOpenResult["blockFrames"]),
    roundTripMs: isRecord(result.roundTripMs)
      ? {
          p50: numberOr(result.roundTripMs.p50, 0),
          p95: numberOr(result.roundTripMs.p95, 0),
          max: numberOr(result.roundTripMs.max, 0),
        }
      : { p50: 0, p95: 0, max: 0 },
  };

  try {
    const port = createTauriPlughostLive(args.sessionId);
    window.postMessage({ type: "openreel:plughost-live-port", sessionId: args.sessionId }, "*", [port]);
  } catch (error) {
    closeTauriPlughostLive(args.sessionId);
    try {
      await invoke("plughost_live_close", { sessionId: args.sessionId });
    } catch {
      // Best effort: the Rust session times out with its helper pipe anyway.
    }
    return { ok: false, kind: "failed", message: errorMessage(error) };
  }
  return open;
}
