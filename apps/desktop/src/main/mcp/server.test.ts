import { mkdtempSync, readFileSync, readdirSync } from "node:fs";
import { connect } from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("electron", () => ({
  app: { getVersion: () => "test", isPackaged: false },
  ipcMain: { on: () => undefined, removeListener: () => undefined },
}));

vi.mock("./renderer-bridge", () => ({
  installRendererBridge: () => ({
    listTools: async () => [{ name: "list_clips", description: "", inputSchema: { type: "object" } }],
    callTool: async () => ({ ok: true, summary: "ok" }),
  }),
  teardownRendererBridge: () => undefined,
}));

import { getMcpStatus, startMcpServer, stopMcpServer, testMcpConnection, rotateMcpToken } from "./server";
import { getMcpClientStatus, recordInitialize, resetClientTrackerForTests, CLIENT_ACTIVE_WINDOW_MS } from "./client-tracker";

describe("MCP server self-probe", () => {
  let dir: string;
  let clock = 1_000_000;

  beforeEach(async () => {
    dir = mkdtempSync(path.join(os.tmpdir(), "openreel-mcp-"));
    process.env.OPENREEL_MCP_ENDPOINT_FILE = path.join(dir, "mcp-endpoint.json");
    clock = 1_000_000;
    resetClientTrackerForTests(() => clock);
    await startMcpServer();
  });

  afterEach(async () => {
    await stopMcpServer();
    delete process.env.OPENREEL_MCP_ENDPOINT_FILE;
    resetClientTrackerForTests();
  });

  it("testMcpConnection does not make a stale client look connected", async () => {
    recordInitialize({ name: "claude-code", version: "1" });
    clock += CLIENT_ACTIVE_WINDOW_MS + 1;
    expect(getMcpClientStatus().connected).toBe(false);
    const result = await testMcpConnection();
    expect(result.ok).toBe(true);
    expect(getMcpClientStatus().connected).toBe(false);
  });

  it("writes the endpoint file atomically (no temp files left, always valid JSON)", async () => {
    const file = process.env.OPENREEL_MCP_ENDPOINT_FILE!;
    for (let i = 0; i < 5; i++) {
      await rotateMcpToken();
      expect(JSON.parse(readFileSync(file, "utf8")).token).toBe(getMcpStatus().token);
    }
    expect(readdirSync(dir)).toEqual(["mcp-endpoint.json"]);
  });

  it("stopMcpServer resolves promptly despite a hung in-flight connection", async () => {
    const { port } = getMcpStatus();
    const socket = connect({ host: "127.0.0.1", port });
    socket.on("error", () => undefined);
    socket.on("data", () => undefined); // flowing, so the peer's FIN/RST surfaces as `close`
    await new Promise<void>((resolve, reject) => {
      socket.once("connect", resolve);
      socket.once("error", reject);
    });
    // A partial request: the server holds the socket awaiting the rest of
    // the headers, so a plain `server.close()` callback would not fire
    // until the headers timeout (60 s) — long past any quit budget.
    socket.write("POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 10\r\n\r\n{");
    await new Promise((resolve) => setTimeout(resolve, 50));

    const started = Date.now();
    await stopMcpServer();
    expect(Date.now() - started).toBeLessThan(5_000);

    const closed = await new Promise<boolean>((resolve) => {
      if (socket.destroyed) return resolve(true);
      const timer = setTimeout(() => resolve(false), 2_000);
      socket.once("close", () => {
        clearTimeout(timer);
        resolve(true);
      });
    });
    expect(closed).toBe(true);
    socket.destroy();
    // Restart so afterEach's stop is exercised on a live server again.
    await startMcpServer();
  });
});
