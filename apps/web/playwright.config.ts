import { readFileSync } from "node:fs";
import { defineConfig, devices } from "@playwright/test";
import { E2E_CHANNEL, GPU_ARGS, NOWEBGPU_ARGS, SOFTWARE_ARGS } from "./e2e/env";

const CI = !!process.env.CI;

const PORT = Number(process.env.OPENREEL_E2E_PORT ?? 5391);

// Duration-balanced sharding (e2e/shard-plan.mjs): the plan maps a project to the titles of the tests this
// shard runs. A project with no entry runs nothing; with no plan every test runs.
const PLAN_FILE = process.env.OPENREEL_E2E_SHARD_PLAN;
const PLAN: Record<string, string[]> | null = PLAN_FILE
  ? (JSON.parse(readFileSync(PLAN_FILE, "utf8")) as Record<string, string[]>)
  : null;
const escapeRegExp = (s: string): string => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
/** Matches exactly the planned tests of one project (the grep title is "<project> <file> <describes> <title>"). */
const planGrep = (project: string): { grep?: RegExp[] } =>
  PLAN
    ? { grep: (PLAN[project] ?? []).length ? PLAN[project].map((t) => new RegExp(`(^|\\s)${escapeRegExp(t)}$`)) : [/^(?!)/] }
    : {};

export default defineConfig({
  testDir: "./e2e",
  globalSetup: "./e2e/global-setup.ts",
  // One editor per test; a single worker keeps GPU/decoder load predictable.
  workers: 1,
  fullyParallel: false,
  // No retries, locally or in CI: a flake must be fixed, not hidden.
  retries: 0,
  forbidOnly: CI,
  timeout: 90_000,
  expect: { timeout: 10_000 },
  reporter: CI
    ? [["list"], ["html", { open: "never", outputFolder: "playwright-report" }]]
    : [["list"]],
  use: {
    baseURL: `http://localhost:${PORT}`,
    channel: E2E_CHANNEL,
    trace: CI ? "retain-on-failure" : "off",
    headless: true,
    viewport: { width: 1600, height: 900 },
  },
  projects: [
    {
      name: "gpu",
      ...planGrep("gpu"),
      // e2e/soak/* is the opt-in long-form soak (playwright.soak.config.ts), never part of the default run.
      // e2e/mobile/* runs only under the mobile-pixel project below.
      // Manual screenshot-audit specs (shots-*.spec.ts, incl. mobile/) are evidence runs, not CI gates:
      // excluded here and from mobile-pixel below; run via a dedicated audit config in future (T1257 soak-pattern).
      testIgnore: [/fallback-.*\.spec\.ts$/, /[\\/]soak[\\/]/, /[\\/]mobile[\\/]/, /[\\/]shots-\d.*\.spec\.ts$/],
      use: {
        launchOptions: {
          args: GPU_ARGS,
        },
      },
    },
    {
      // Chrome with WebGPU switched off (requestAdapter() is null and the spec
      // also deletes navigator.gpu): the renderer factory lands on
      // Canvas2DFallbackRenderer while hardware WebGL2 stays available.
      name: "fallback-nowebgpu",
      ...planGrep("fallback-nowebgpu"),
      testMatch: /fallback-.*\.spec\.ts$/,
      testIgnore: /[\\/]mobile[\\/]/,
      use: {
        launchOptions: {
          args: NOWEBGPU_ARGS,
        },
      },
    },
    {
      // No GPU at all (SwiftShader/software): the pure software path.
      name: "fallback-software",
      ...planGrep("fallback-software"),
      testMatch: /fallback-.*\.spec\.ts$/,
      testIgnore: /[\\/]mobile[\\/]/,
      use: {
        launchOptions: {
          args: SOFTWARE_ARGS,
        },
      },
    },
    {
      // Pixel 7 emulation (Android UA, touch, narrow viewport) for the specs
      // under e2e/mobile/: the Capacitor shell gate. A plain Android browser
      // must still hit MobileBlocker; only a page whose Capacitor global
      // reports Android (see src/native/capacitor-bridge.ts) reaches
      // MobileProjectHome. The desktop projects above ignore this directory.
      name: "mobile-pixel",
      ...planGrep("mobile-pixel"),
      testMatch: /[\\/]mobile[\\/].*\.spec\.ts$/,
      // Manual shots-* audits excluded (see gpu comment above).
      testIgnore: /[\\/]shots-\d.*\.spec\.ts$/,
      use: {
        ...devices["Pixel 7"],
        hasTouch: true,
      },
    },
  ],
  webServer: {
    // OPENREEL_E2E_DIST=<dir of a build made with VITE_OPENREEL_E2E=1> serves that PRODUCTION bundle
    // (tree-shaken, minified) instead of the dev server, to prove an optimisation did not drop code
    // the dev server keeps (e.g. package.json "sideEffects").
    command: process.env.OPENREEL_E2E_DIST
      ? `npx vite preview --outDir ${process.env.OPENREEL_E2E_DIST} --port ${PORT} --strictPort`
      : `npx vite --port ${PORT} --strictPort`,
    port: PORT,
    reuseExistingServer: false,
    timeout: 120_000,
    // The cloud-template e2e mocks `**/templates/scriptable` by route intercept, but
    // TemplateCloudService returns [] without fetching when no cloud URL is configured
    // (CLOUD_URL_CONFIGURED; services/template-cloud-service.ts) — so the mocked
    // cloud-e2e-1 template never reached the gallery. 8787 is config/api-endpoints.ts's
    // unconfigured fallback origin, so setting it only flips that guard (the product
    // guard itself stays). This env reaches the dev server only; for the
    // OPENREEL_E2E_DIST preview bundle VITE_* values are inlined at build time, so the
    // same var is set on the `vite build` step in ci.yml's e2e job.
    env: {
      VITE_OPENREEL_E2E: "1",
      VITE_OPENREEL_CLOUD_URL: process.env.VITE_OPENREEL_CLOUD_URL || "http://localhost:8787",
    },
  },
});
