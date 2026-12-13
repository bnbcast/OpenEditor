import { afterEach, describe, expect, it, vi } from "vitest";
import { makeDirectBYOKClient, validateAIEndpoint } from "./direct-llm-transport";

afterEach(() => { vi.unstubAllGlobals(); delete (window as unknown as { openreel?: unknown }).openreel; });

function installDesktopCloud(body: unknown, status = 200) {
  const cloudFetch = vi.fn(async (_service: string, _path: string, _options?: { method?: string; headers?: Record<string, string>; body?: string; baseUrl?: string }) => ({
    status,
    statusText: status === 200 ? "OK" : "Error",
    headers: { "content-type": "application/json" },
    body: new TextEncoder().encode(typeof body === "string" ? body : JSON.stringify(body)).buffer,
  }));
  (window as unknown as { openreel: unknown }).openreel = { platform: "desktop", cloud: { fetch: cloudFetch } };
  return cloudFetch;
}
describe("direct BYOK adapters", () => {
  it.each(["http://example.com/v1", "https://user:pass@example.com/v1", "https://example.com/v1?key=x", "javascript:alert(1)"])("rejects unsafe endpoint %s", (url) => expect(() => validateAIEndpoint(url)).toThrow());
  it("supports localhost without authentication and custom model IDs", async () => {
    const fetch = vi.fn(async () => new Response(JSON.stringify({ choices: [{ message: { content: "ready" }, finish_reason: "stop" }] }), { status: 200 })); vi.stubGlobal("fetch", fetch);
    const client = makeDirectBYOKClient({ provider: "compatible", baseUrl: "http://localhost:1234/v1/", model: "custom/model", apiKey: "" });
    expect((await client.complete({ messages: [], tools: [] })).text).toBe("ready");
    const [url, init] = fetch.mock.calls[0] as unknown as [string, globalThis.RequestInit];
    expect(url).toBe("http://localhost:1234/v1/chat/completions"); expect(init.credentials).toBe("omit"); expect(init.redirect).toBe("error"); expect(JSON.parse(init.body as string).model).toBe("custom/model");
  });
  it("uses the Anthropic adapter and never exposes upstream credential echoes in errors", async () => {
    const fetch = vi.fn(async () => new Response("fixture-secret-echo", { status: 401 })); vi.stubGlobal("fetch", fetch);
    const client = makeDirectBYOKClient({ provider: "anthropic", baseUrl: "https://example.com/v1", model: "fixture-model", apiKey: "fixture-key" });
    await expect(client.complete({ messages: [], tools: [] })).rejects.toThrow(/HTTP 401/);
    await expect(client.complete({ messages: [], tools: [] })).rejects.not.toThrow(/fixture-secret/);
  });
  it("explains browser network/CORS failure without proxying", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => { throw new TypeError("Failed to fetch"); }));
    const client = makeDirectBYOKClient({ provider: "openai", baseUrl: "https://example.com/v1", model: "fixture", apiKey: "fixture" });
    await expect(client.complete({ messages: [], tools: [] })).rejects.toThrow(/CORS/);
  });
  it("routes default OpenAI through cloud.fetch without forwarding the key or using raw fetch", async () => {
    const cloudFetch = installDesktopCloud({ choices: [{ message: { content: "ready" }, finish_reason: "stop" }] });
    const fetch = vi.fn(async () => { throw new Error("raw fetch must not run on desktop"); }); vi.stubGlobal("fetch", fetch);
    const client = makeDirectBYOKClient({ provider: "openai", baseUrl: "https://api.openai.com/v1", model: "gpt-4o", apiKey: "fixture-key" });
    expect((await client.complete({ messages: [], tools: [] })).text).toBe("ready");
    expect(fetch).not.toHaveBeenCalled();
    expect(cloudFetch).toHaveBeenCalledTimes(1);
    const [service, path, opts] = cloudFetch.mock.calls[0] as unknown as [string, string, { method: string; headers: Record<string, string>; body: string; baseUrl?: string }];
    expect(service).toBe("openai"); expect(path).toBe("/chat/completions"); expect(opts.method).toBe("POST");
    expect(opts.headers).toEqual({ "Content-Type": "application/json" }); expect(opts.baseUrl).toBeUndefined();
    expect(JSON.parse(opts.body).model).toBe("gpt-4o");
  });
  it("routes custom endpoints through the compatible cloud services with baseUrl", async () => {
    const cloudFetch = installDesktopCloud({ choices: [{ message: { content: "ready" }, finish_reason: "stop" }] });
    const client = makeDirectBYOKClient({ provider: "compatible", baseUrl: "http://localhost:11434/v1", model: "local", apiKey: "" });
    await client.complete({ messages: [], tools: [] });
    expect(cloudFetch.mock.calls[0].slice(0, 2)).toEqual(["openai-compatible", "/chat/completions"]);
    expect(cloudFetch.mock.calls[0][2]).toMatchObject({ baseUrl: "http://localhost:11434/v1" });
  });
  it("routes default Anthropic directly and custom Anthropic as anthropic-compatible", async () => {
    const cloudFetch = installDesktopCloud({ content: [{ type: "text", text: "ready" }] });
    await makeDirectBYOKClient({ provider: "anthropic", baseUrl: "https://api.anthropic.com/v1", model: "fixture-model", apiKey: "fixture-key" }).complete({ messages: [], tools: [] });
    expect(cloudFetch.mock.calls[0].slice(0, 2)).toEqual(["anthropic", "/messages"]);
    expect(cloudFetch.mock.calls[0][2]?.baseUrl).toBeUndefined();
    await makeDirectBYOKClient({ provider: "anthropic", baseUrl: "https://gateway.example/v1", model: "fixture-model", apiKey: "fixture-key" }).complete({ messages: [], tools: [] });
    expect(cloudFetch.mock.calls[1].slice(0, 2)).toEqual(["anthropic-compatible", "/messages"]);
    expect(cloudFetch.mock.calls[1][2]).toMatchObject({ baseUrl: "https://gateway.example/v1" });
  });
  it("surfaces desktop HTTP errors like raw-fetch HTTP errors", async () => {
    installDesktopCloud("", 401);
    const client = makeDirectBYOKClient({ provider: "openai", baseUrl: "https://api.openai.com/v1", model: "gpt-4o", apiKey: "fixture-key" });
    await expect(client.complete({ messages: [], tools: [] })).rejects.toThrow(/HTTP 401/);
  });
});
