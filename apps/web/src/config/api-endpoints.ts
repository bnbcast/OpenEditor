/**
 * Centralized API endpoint configuration.
 *
 * All external service URLs should be defined here so they can be
 * swapped for different environments or self-hosted instances.
 */

const isDev = import.meta.env.DEV;

/**
 * Cloud services (fork default: self-hosted/local only).
 * Production builds previously defaulted to the upstream vendor's hosted
 * api.openreel.video / openreel-3pq.pages.dev, so template lists, collab
 * rooms, and share lookups silently contacted a third party. Point this at
 * YOUR OWN deployment of apps/cloud if you enable those features.
 */
const envCloudUrl = import.meta.env.VITE_OPENREEL_CLOUD_URL as string | undefined;
/** True only when the deployer explicitly configured a cloud URL via VITE_OPENREEL_CLOUD_URL. */
export const CLOUD_URL_CONFIGURED = Boolean(envCloudUrl?.trim());
export const OPENREEL_CLOUD_URL = envCloudUrl?.trim() ? envCloudUrl.trim() : "http://localhost:8787";

/** Media shares are served same-origin via /api (Pages Function -> your cloud worker). */
export const SHARE_API_URL = isDev ? OPENREEL_CLOUD_URL : "/api";

/**
 * Third-party API base URLs.
 * These are used by the api-proxy service in dev mode (direct calls)
 * and by the Cloudflare Pages Function proxy in production.
 * Application code should use apiFetch() from services/api-proxy.ts
 * instead of importing these directly.
 */
