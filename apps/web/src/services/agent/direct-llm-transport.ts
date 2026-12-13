import { makeClientFromSend, withRetry, LLMHttpError, parseRetryAfterMs, type LLMClient } from "@openreel/agent/llm";
import { AI_PROVIDER_DEFAULTS, isOllamaEndpoint, OLLAMA_ORIGINS_HINT } from "../ai-models";
import type { AIProvider } from "../../stores/ai-connection-store";

interface DirectConnection { provider: AIProvider; baseUrl: string; model: string; apiKey: string; signal?: AbortSignal }
export function validateAIEndpoint(baseUrl: string): string {
  const url = new URL(baseUrl.trim());
  const local = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  if (url.username || url.password || url.search || url.hash || (url.protocol !== "https:" && !(local && url.protocol === "http:"))) throw new Error("Use an HTTPS base URL, or HTTP on localhost, without credentials, query parameters or fragments.");
  url.pathname = url.pathname.replace(/\/(?:chat\/completions|messages)\/?$/, "");
  return url.href.replace(/\/+$/, "");
}

type DesktopCloudService = "openai" | "anthropic" | "openai-compatible" | "anthropic-compatible";
type DesktopCloudFetch = (
  service: DesktopCloudService,
  path: string,
  options?: { method?: string; headers?: Record<string, string>; body?: string; baseUrl?: string },
) => Promise<{ status: number; statusText: string; headers: Record<string, string>; body: ArrayBuffer }>;

/**
 * The desktop proxy bridge (`window.openreel.cloud.fetch`), present in both
 * the Electron preload and the Tauri bridge shim, absent on the web. Raw
 * `fetch` from a `tauri://localhost` (or Electron) renderer origin is subject
 * to the provider's CORS policy, so desktop calls go through the main
 * process instead — the same route `api-proxy.ts` uses for its desktop
 * branch. No bridge => the web keeps the unchanged direct `fetch` below.
 */
function desktopCloudFetch(): DesktopCloudFetch | undefined {
  try {
    if (typeof window === "undefined") return undefined;
    const cloudFetch = window.openreel?.cloud?.fetch;
    return typeof cloudFetch === "function" ? (cloudFetch as DesktopCloudFetch) : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Map a connection to a `cloud.fetch` service. The direct services
 * (`openai`/`anthropic`) pin the endpoint to the provider's default host in
 * the main process, so they are only used when the (validated) base URL is
 * exactly that default; any custom endpoint — `compatible`, or an
 * openai/anthropic provider pointed elsewhere — goes through the matching
 * `-compatible` service with `baseUrl` forwarded.
 */
function desktopRoute(
  providerKind: AIProvider,
  baseUrl: string,
  wireProvider: "openai" | "anthropic",
): { service: DesktopCloudService; baseUrl?: string } {
  if (wireProvider === "anthropic") {
    return baseUrl === AI_PROVIDER_DEFAULTS.anthropic.baseUrl
      ? { service: "anthropic" }
      : { service: "anthropic-compatible", baseUrl };
  }
  return providerKind === "openai" && baseUrl === AI_PROVIDER_DEFAULTS.openai.baseUrl
    ? { service: "openai" }
    : { service: "openai-compatible", baseUrl };
}

export function makeDirectBYOKClient(options: DirectConnection): LLMClient {
  const baseUrl = validateAIEndpoint(options.baseUrl);
  if (!options.model.trim()) throw new Error("Enter a model ID that supports tools.");
  if (options.apiKey && /[\r\n]/.test(options.apiKey)) throw new Error("Invalid API key.");
  const provider = options.provider === "anthropic" ? "anthropic" : "openai";
  const path = provider === "anthropic" ? "/messages" : "/chat/completions";
  const route = desktopRoute(options.provider, baseUrl, provider);
  const send = withRetry(async (body: unknown) => {
    options.signal?.throwIfAborted();
    const cloudFetch = desktopCloudFetch();
    let res: Response;
    try {
      if (cloudFetch) {
        // The main process injects the stored key and strips/overrides any
        // renderer-supplied auth headers (Electron `cloud.ts` / Tauri
        // `cloud.rs`), so `options.apiKey` is deliberately NOT forwarded:
        // on desktop the effective key is the stored service key, falling
        // back to the remembered AI-connection key (`ai-connection-key`).
        // The bridge has no abort signal — `throwIfAborted` above and
        // `withRetry`'s between-attempt checks still honour `signal`.
        // Rebuild a `Response` so the ok/status/json handling below is
        // identical for both transports.
        const result = await cloudFetch(route.service, path, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(body),
          ...(route.baseUrl ? { baseUrl: route.baseUrl } : {}),
        });
        res = new Response(result.body, { status: result.status, statusText: result.statusText, headers: result.headers });
      } else {
        res = await fetch(`${baseUrl}${path}`, { method: "POST", redirect: "error", credentials: "omit", headers: { "Content-Type": "application/json", ...(provider === "anthropic" ? { "x-api-key": options.apiKey, "anthropic-version": "2023-06-01", "anthropic-dangerous-direct-browser-access": "true" } : options.apiKey ? { Authorization: `Bearer ${options.apiKey}` } : {}) }, body: JSON.stringify(body), signal: options.signal });
      }
    } catch (error) {
      if (options.signal?.aborted) throw error;
      if (cloudFetch) throw new Error("The model endpoint could not be reached through the desktop proxy. Check its URL, the stored API key and provider settings.");
      if (isOllamaEndpoint(baseUrl)) throw new Error(OLLAMA_ORIGINS_HINT);
      throw new Error("The model endpoint could not be reached. Check its URL and browser CORS support. No proxy or security bypass is used.");
    }
    // Never include upstream response bodies: providers can echo credentials.
    if (!res.ok) throw new LLMHttpError(`Model endpoint returned HTTP ${res.status}. Check the key, model ID and provider settings.`, res.status, parseRetryAfterMs(res.headers.get("retry-after")));
    let raw: unknown;
    try { raw = await res.json(); } catch { throw new Error("The endpoint returned invalid JSON. Check the API adapter and endpoint."); }
    if (!raw || typeof raw !== "object" || (provider === "openai" && !("choices" in raw)) || (provider === "anthropic" && !("content" in raw))) throw new Error("The endpoint returned an unsupported response. Choose the correct API adapter and a tool-capable model.");
    return raw;
  }, { signal: options.signal, retries: 2 });
  return makeClientFromSend({ provider, model: options.model.trim(), maxTokens: 4096, send });
}
