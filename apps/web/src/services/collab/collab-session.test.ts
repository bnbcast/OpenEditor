import "../../test/install-local-storage-mock";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// The session pulls in the whole editor; stub the stores/host/engine and
// drive only the transport (fetch POST + WebSocket reconnect) under test.
vi.mock("@openreel/collab", () => {
  class FakeEngine {
    subscribe() {
      return () => undefined;
    }
    onNotice() {
      return () => undefined;
    }
    getSnapshot() {
      return { status: "connecting", role: "editor", clientId: "me", confirmedSeq: 0, pending: 0, peers: [], locks: [] };
    }
    handleOpen() {
      return undefined;
    }
    handleClose() {
      return undefined;
    }
    handleMessage() {
      return Promise.resolve();
    }
    localApplied() {
      return undefined;
    }
    setPresence() {
      return undefined;
    }
    setLock() {
      return undefined;
    }
    sendPing() {
      return undefined;
    }
    stop() {
      return undefined;
    }
  }
  return { CollabEngine: FakeEngine, colorForId: () => "#000000" };
});

vi.mock("./collab-host", () => ({
  createProjectStoreHost: () => ({
    getProject: () => ({}),
    loadNextReplacementAsNewProject: () => undefined,
  }),
}));

vi.mock("../../stores/project-store", () => ({
  useProjectStore: {
    getState: () => ({
      actionHistory: { subscribeApplied: () => () => undefined },
      project: { activeSequenceId: null },
    }),
  },
}));

vi.mock("../../stores/timeline-store", () => ({
  useTimelineStore: {
    getState: () => ({ playheadPosition: 0 }),
    subscribe: () => () => undefined,
  },
}));

vi.mock("../../stores/ui-store", () => ({
  useUIStore: {
    getState: () => ({ selectedItems: [] }),
    subscribe: () => () => undefined,
  },
}));

vi.mock("../../stores/notification-store", () => ({
  toast: { error: () => undefined, warning: () => undefined, success: () => undefined },
}));

vi.mock("../project-lock", () => ({ setExternalReadOnly: () => undefined }));

import { joinCollab, leaveCollab, startCollab } from "./collab-session";
import { useCollabStore } from "./collab-store";

if (typeof globalThis.crypto?.randomUUID !== "function") {
  Object.defineProperty(globalThis, "crypto", { value: { randomUUID: () => randomUUID() }, configurable: true });
}

class FakeSocket {
  static readonly OPEN = 1;
  onopen: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  readyState = 0;
  readonly sent: string[] = [];
  constructor(readonly url: string) {
    sockets.push(this);
  }
  send(data: string) {
    this.sent.push(data);
  }
  close() {
    this.readyState = 3;
  }
}

const sockets: FakeSocket[] = [];
const ROOM = `r_${"a".repeat(32)}`;
const SERVER = "https://collab.example.test";

function closeLatestSocket() {
  const socket = sockets[sockets.length - 1];
  socket.onclose?.({ code: 1006 } as unknown as CloseEvent);
  vi.advanceTimersByTime(20_000);
}

beforeEach(() => {
  sockets.length = 0;
  vi.stubGlobal("WebSocket", FakeSocket);
  useCollabStore.setState({ dialogOpen: false, pendingInvite: null, session: null, snapshot: null, error: null });
});

afterEach(() => {
  leaveCollab();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("startCollab unreachable server", () => {
  it("turns a raw fetch TypeError into a friendly message naming the server", async () => {
    const fetchMock = vi.fn(async () => {
      throw new TypeError("Failed to fetch");
    });
    vi.stubGlobal("fetch", fetchMock);

    await expect(startCollab({ name: "Bob", server: SERVER })).rejects.toThrowError(
      `Could not reach the collaboration server at ${SERVER}.`,
    );
    await expect(startCollab({ name: "Bob", server: SERVER })).rejects.not.toThrowError("Failed to fetch");
    expect(fetchMock).toHaveBeenCalledWith(`${SERVER}/v1/collab/rooms`, expect.objectContaining({ method: "POST" }));
  });

  it("lets non-TypeError fetch failures propagate unchanged", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => {
      throw new Error("boom");
    }));
    await expect(startCollab({ name: "Bob", server: SERVER })).rejects.toThrowError("boom");
  });
});

describe("joinCollab reconnect cap", () => {
  it("gives up after the reconnect budget instead of retrying forever", () => {
    vi.useFakeTimers();
    joinCollab({ roomId: ROOM, key: "KEY", server: SERVER }, "Bob");
    expect(sockets).toHaveLength(1);
    expect(useCollabStore.getState().session?.server).toBe(SERVER);

    for (let i = 0; i < 20 && !useCollabStore.getState().error; i += 1) closeLatestSocket();

    // Initial socket plus six reconnect attempts, then a friendly failure
    // (which also clears the session, so the dialog stops showing "Connecting…").
    expect(sockets).toHaveLength(7);
    expect(useCollabStore.getState().error).toContain(`Could not reach the collaboration server at ${SERVER}.`);
    expect(useCollabStore.getState().session).toBeNull();
    expect(useCollabStore.getState().snapshot).toBeNull();

    vi.advanceTimersByTime(120_000);
    expect(sockets).toHaveLength(7);
  });

  it("resets the budget when a socket actually opens", () => {
    vi.useFakeTimers();
    joinCollab({ roomId: ROOM, key: "KEY", server: SERVER }, "Bob");
    closeLatestSocket();
    closeLatestSocket();
    expect(sockets).toHaveLength(3);

    sockets[sockets.length - 1].onopen?.(new Event("open"));

    for (let i = 0; i < 20 && !useCollabStore.getState().error; i += 1) closeLatestSocket();
    // Three sockets before the open, then a fresh budget of six reconnects.
    expect(sockets).toHaveLength(9);
    expect(useCollabStore.getState().error).toContain("Could not reach the collaboration server");
  });
});
