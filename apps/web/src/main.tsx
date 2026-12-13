import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { MobileBlocker, isMobileBrowser, supportsBrowserEditing } from "./components/MobileBlocker";
import { initNativePlatform, isNativeMobile } from "./native/capacitor-bridge";
import "./index.css";
import { AppProviders } from "./components/AppProviders";
import { registerServiceWorker } from "./services/service-worker";
import { initCustomFonts } from "./components/editor/inspector/font-options";
import { setEncoderBackendFactory } from "@openreel/core/export/encoder-backend";
import { installRawWorker } from "./services/raw-worker-client";
import { startRawThumbnailSync } from "./services/raw-thumbnails";
import { compositionIdFromHash } from "./services/linked-comp-protocol";
import { segmentWorkerFromHash } from "./services/export-queue/segment-worker-protocol";
import { initWebI18n } from "./i18n/init";
import { followLanguageDictionary } from "@openreel/i18n/translate";

performance.mark("openreel:entry");
initWebI18n();
followLanguageDictionary();

// Capacitor detection reads only the Capacitor global, never the Tauri
// bridge, so it is safe to compute synchronously: a native-mobile shell is
// never blocked by (or made to wait for) the desktop bridge chunk below.
const nativeMobile = isNativeMobile();

// Tauri shell: install window.openreel from the Tauri globals BEFORE the
// isDesktop check (Electron installs it via preload instead). Guarded
// dynamic import (T178): tauri-bridge (~33 KB plus its plughost-live
// transport) is dead code in web/mobile/Electron builds, so it must not sit
// in the entry chunk -- it is fetched only when a Tauri global is actually
// present. Best-effort: a failed import/install never blocks or breaks
// startup, it just leaves isDesktop reading whatever bridge already exists
// (Electron preload, or none).
const tauriBridgeReady: Promise<void> = (async () => {
  try {
    if (typeof window === "undefined") return;
    const tauriGlobals = window as unknown as { __TAURI__?: unknown; __TAURI_INTERNALS__?: unknown };
    if (!tauriGlobals.__TAURI__ && !tauriGlobals.__TAURI_INTERNALS__) return;
    const { installTauriBridge } = await import("./desktop/tauri-bridge");
    installTauriBridge();
  } catch {
    // Bridge install is best-effort only.
  }
})();

// Platform flags are read only after tauriBridgeReady settles (see
// platformReady below): computing isDesktop/blocked synchronously here
// would race the dynamic import and misclassify a Tauri webview as a
// (possibly blocked) web client. renderApplication awaits platformReady
// before its first render, so no MobileBlocker/App can flash with the
// placeholder values. desktopNativeReady likewise starts out resolved and
// is replaced by the real desktop promise inside platformReady, before
// renderApplication reads it.
let isDesktop = false;
let mobile = false;
let blocked = false;
let desktopNativeReady: Promise<void> = Promise.resolve();
const platformReady: Promise<void> = tauriBridgeReady.then(() => {
  isDesktop = typeof window !== "undefined" && window.openreel?.platform === "desktop";
  mobile = !isDesktop && !nativeMobile && isMobileBrowser(navigator);
  blocked = mobile || (!isDesktop && !nativeMobile && !supportsBrowserEditing());

  if (!blocked) {
    installRawWorker();
    startRawThumbnailSync();
    initNativePlatform();
    // Service workers are a web-shell concern; inside the APK the bundle is
    // the cache and a stale SW could pin outdated chunks across app updates.
    if (!isNativeMobile()) void registerServiceWorker();
    // Native (Capacitor/Android) shell: back-button handling + splash hide. Lazy and
    // self-guarded (no-ops off native Android); never blocks or breaks web startup.
    void import("./native/useAndroidBackButton")
      .then((native) => native.useAndroidBackButton())
      .catch(() => undefined);
    // Android share/open-with intake (native plugin copies shared Uris to
    // cache; JS imports them). Lazy and self-guarded (Android only).
    if (nativeMobile) {
      void import("./native/share-intent")
        .then((native) => native.initShareIntents())
        .catch(() => undefined);
    }
    void initCustomFonts();
  }

  if (!blocked && import.meta.env.VITE_OPENREEL_E2E === "1") {
    void import("./e2e-hook").then(async (module) => {
      await module.prepareE2EHook();
      module.installE2EHook();
    });
  }

  // Desktop native decode, path hydration and the ffmpeg export backend are desktop-only, so they load as a
  // separate chunk instead of sitting in the web entry. The first render waits for them (in parallel with the
  // DesktopApp chunk, see renderApplication), so no import, decode or export can start before they are installed.
  desktopNativeReady = !isDesktop
    ? Promise.resolve()
    : Promise.all([
      import("./services/native-decode"),
      import("./services/native-path-hydration"),
      import("./services/native-ffmpeg-backend"),
      import("./services/tauri-export-backend"),
    ]).then(([decode, hydration, backend, tauriBackend]) => {
      decode.installDesktopNativeDecode();
      hydration.startNativePathHydration();
      // Global default factory, Tauri-aware (T52, T44 pattern): a Tauri shell
      // gets TauriFFmpegBackend (invoke pipe transport; its buildArgs defaults
      // to the T43 Rust argv builder), Electron gets null -> NativeFFmpegBackend
      // exactly as before. Segment workers overwrite this factory per segment.
      const resolveExportOutputPath = () =>
        (window as { __openreelExportPath?: string }).__openreelExportPath ?? "";
      setEncoderBackendFactory(
        () =>
          tauriBackend.createTauriBackendIfTauri(resolveExportOutputPath) ??
          new backend.NativeFFmpegBackend(resolveExportOutputPath),
      );
    })
    .catch((error: unknown) => {
      console.error("[openreel] desktop native decode / export backend failed to load", error);
    });

  // Hosted audio plugins (desktop): report plugins a project uses that this computer lacks, whenever a project opens.
  if (isDesktop) void import("./services/native-plugin-report").then((report) => report.startNativePluginReport());
});

// The editor chunk (1.6 MB) and engine init are warmed by DesktopApp's idle callback
// once the welcome screen is mounted. Queueing them here instead made the editor
// chunk's synchronous evaluation compete with (and delay) the welcome screen's first
// render by ~300 ms on a cold launch.

const root = document.getElementById("root")!;

async function renderCompositionWindow(compositionId: string): Promise<void> {
  const { CompositionWindow } = await import("./components/composition/CompositionWindow");
  ReactDOM.createRoot(root).render(
    <React.StrictMode>
      <AppProviders>
        <CompositionWindow compositionId={compositionId} />
      </AppProviders>
    </React.StrictMode>,
  );
}

async function renderApplication(): Promise<void> {
  // Platform flags (isDesktop/blocked) and desktopNativeReady are only
  // settled once the guarded Tauri bridge import has run; awaiting
  // platformReady first is what keeps a Tauri webview from flashing the
  // MobileBlocker (or the web App) before window.openreel exists. Off
  // Tauri the bridge promise is already resolved, so this is a microtask.
  await platformReady;
  // A hidden worker window of a parallel export renders segments or audio and shows nothing.
  // The hash is only ever produced by a desktop shell (Electron segment-export, Tauri
  // segment_worker_open), so it is checked before the mobile blocker and not gated on
  // isDesktop: in a Tauri aux webview a failed/delayed bridge install must not render the
  // full editor (or MobileBlocker) instead. runSegmentWorker itself requires the bridge.
  const worker = segmentWorkerFromHash(window.location.hash);
  if (worker) {
    await desktopNativeReady;
    void import("./services/export-queue/segment-worker")
      .then((module) => module.runSegmentWorker(worker.sessionId, worker.role))
      .catch((error: unknown) => console.error("[openreel] segment worker failed to start", error));
    return;
  }
  // A linked composition window shows only that composition's editor (see linked-comp-bridge).
  // Like the worker route it is an explicit aux-window hash, so it boots before the mobile
  // blocker (and was never gated on isDesktop: the web BroadcastChannel window uses it too).
  const compositionId = compositionIdFromHash(window.location.hash);
  if (compositionId) {
    await desktopNativeReady;
    await renderCompositionWindow(compositionId);
    return;
  }
  if (blocked) {
    ReactDOM.createRoot(root).render(<MobileBlocker mobile={mobile} />);
    return;
  }
  // Desktop: resolve the (tiny) DesktopApp chunk BEFORE the first render instead of
  // suspending on React.lazy. A Suspense fallback that has already committed makes
  // React hold the resolved content back until 300 ms after the fallback appeared,
  // which showed up as ~250 ms of dead time between chunk arrival and the welcome
  // screen on a cold launch.
  let application: React.ReactNode = <App />;
  if (isDesktop) {
    const loadDesktopApp = () => import("./desktop/DesktopApp");
    // A failed chunk fetch must not leave a blank window: retry once, then fall back to the
    // lazy/Suspense path so the failure surfaces through React like it did before.
    const [module] = await Promise.all([
      loadDesktopApp()
        .catch(() => new Promise<void>((resolve) => setTimeout(resolve, 400)).then(loadDesktopApp))
        .catch(() => null),
      desktopNativeReady,
    ]);
    if (module) {
      application = <module.DesktopApp />;
    } else {
      const LazyDesktopApp = React.lazy(() => loadDesktopApp().then((m) => ({ default: m.DesktopApp })));
      application = (
        <React.Suspense fallback={<div className="h-screen w-screen bg-bg text-fg" data-testid="desktop-boot-shell" />}>
          <LazyDesktopApp />
        </React.Suspense>
      );
    }
  }

  performance.mark("openreel:first-render");
  ReactDOM.createRoot(root).render(
    <React.StrictMode>
      <AppProviders>{application}</AppProviders>
    </React.StrictMode>,
  );
}

void renderApplication();
