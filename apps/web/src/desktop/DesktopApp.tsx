import { useCollabStore } from "../services/collab/collab-store";
import type { JSX } from "react";
import { Suspense, lazy, useEffect, useState } from "react";
import { WindowControls } from "./shell/WindowControls";
import App from "../App";
import { ErrorBoundary } from "../components/ErrorBoundary";
import { useProjectStore } from "../stores/project-store";
import { openEditorProject } from "../services/project-replacement";
import { autoSaveManager } from "../services/auto-save";
import { UpdateBanner } from "./UpdateBanner";
import {
  installRendererCrashHandlers,
  reportRendererCrash,
} from "./crash-reporting";
import { installTauriAudioWarm } from "./tauri-audio-warm";
import { useSettingsStore } from "../stores/settings-store";
import { usePluginManagerStore } from "../stores/plugin-manager-store";
import { useProjectManagerStore } from "../stores/project-manager-store";
import { keyboardShortcuts } from "../services/keyboard-shortcuts";
import { ensureEditorInitialized } from "../hooks/useEditorPreload";
import { useOnboardingStore } from "../stores/onboarding-store";
import { installOnboardingSync } from "../components/onboarding/shell/onboarding-sync";
import { handleProjectOpenedOnWelcomeRoute, isWelcomeRoute } from "../components/onboarding/shell/agent-flip";
import { withUserProjectCreation } from "../components/onboarding/shell/project-intent";
import { languageStore } from "@openreel/i18n";
import { translate } from "@openreel/i18n/translate";

// Sheets (and their chunks) only load once something asks for one; the host is just a router.
const OnboardingHost = lazy(() => import("../components/onboarding/shell/OnboardingHost"));

function mark(name: string): void {
  try {
    performance.mark(name);
  } catch {
    // Marks are diagnostics only.
  }
}

/** Mirrors the `window.openreel.mcp.onRequest` handler shape in `types/global.d.ts`. */
export interface DesktopMcpBridgeRequest {
  callId: string;
  kind: "listTools" | "callTool";
  name?: string;
  args?: Record<string, unknown>;
  /** Set by the main process for watch-folder work only. */
  origin?: "watch-folders";
}

/** Mirrors the `window.openreel.mcp.onRequest` response shape in `types/global.d.ts`. */
export interface DesktopMcpBridgeResponse {
  ok: boolean;
  result?: unknown;
  error?: string;
}

export type DesktopMcpBridgeRequestHandler = (
  req: DesktopMcpBridgeRequest,
) => Promise<DesktopMcpBridgeResponse>;

/**
 * Transport-agnostic core of the Electron MCP registration in `DesktopApp`
 * below: the caller supplies how requests arrive (and replies are correlated
 * back by the transport), this supplies the shared execution path. The Tauri
 * shell reuses it through a fake transport in `./tauri-mcp-handler` instead
 * of `window.openreel.mcp.onRequest`; both end up in
 * `services/agent/mcp-listener.handleMcpBridgeRequest` against the same
 * `LiveEditorHost`, with the same export job runner installed.
 *
 * Connects immediately through `onRequest`, but only loads the registry and
 * export runner when the first request arrives. An idle callback can still
 * interrupt a drag or playback once module evaluation starts. Concurrent
 * requests share one initialization; a failed import can retry.
 *
 * Returns the transport's unsubscribe function.
 */
export function registerDesktopMcpHandler(
  onRequest: (handler: DesktopMcpBridgeRequestHandler) => () => void,
): () => void {
  type Listener = typeof import("../services/agent/mcp-listener");
  let loading: Promise<Listener> | undefined;
  const loadAgentStack = (): Promise<Listener> => {
    loading ??= Promise.all([
      import("../services/agent/host-singleton"),
      import("../services/agent/export-job-runner"),
      import("../services/agent/mcp-listener"),
    ]).then(([host, jobs, listener]) => {
      host.getLiveEditorHost().setJobRunner(jobs.createExportJobRunner());
      return listener;
    }).catch((error) => {
      loading = undefined;
      throw error;
    });
    return loading;
  };
  return onRequest(async (req) => {
    const listener = await loadAgentStack();
    return listener.handleMcpBridgeRequest(req);
  });
}

export function DesktopApp(): JSX.Element {
  const [editorRoute, setEditorRoute] = useState(() =>
    window.location.hash.startsWith("#/editor"),
  );
  useEffect(() => {
    mark("openreel:desktop-app-mounted");
    // No idle warm-up of the editor chunk/engines here: loading them while the
    // welcome screen shows inflates idle RAM (the GPU process in particular).
    // Editor initialization is deferred to `ensureEditorInitialized`, triggered
    // below only on entering the editor route or an explicit open/new action.
  }, []);
  // Tauri-only audio warm (Electron keeps its preload warm frame): silent playback on first gesture.
  useEffect(() => ((window.openreel as any)?.__tauri ? installTauriAudioWarm() : undefined), []);
  useEffect(() => {
    mark(editorRoute ? "openreel:editor-mounted" : "openreel:welcome-visible");
    if (editorRoute) void ensureEditorInitialized();
  }, [editorRoute]);
  // Returning users need no onboarding code until they open a sheet.
  const sheetRequested = useOnboardingStore((state) => Boolean(state.openSheet));
  useEffect(() => installOnboardingSync(), []);
  useEffect(() => {
    const update = () => {
      const hash = window.location.hash;
      setEditorRoute(hash.startsWith("#/editor"));
      // `#/new` is already editor intent (a project is being created), so
      // start initialization during creation instead of waiting for `#/editor`.
      if (hash.startsWith("#/editor") || hash.startsWith("#/new")) {
        void ensureEditorInitialized();
      }
    };
    update();
    window.addEventListener("hashchange", update);
    return () => window.removeEventListener("hashchange", update);
  }, []);
  // Drive native-menu actions into the app: undo/redo hit the project store
  // directly; new/open use the same project flow as the shared editor.
  useEffect(() => {
    const bridge = window.openreel;
    if (!bridge?.onMenuAction) return;
    return bridge.onMenuAction((id) => {
      switch (id) {
        case "undo":
          void useProjectStore.getState().undo();
          break;
        case "redo":
          void useProjectStore.getState().redo();
          break;
        case "selectAll": {
          const active = document.activeElement;
          const editable = active instanceof HTMLElement
            ? active.closest('[contenteditable]:not([contenteditable="false"])')
            : null;
          if (active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement) {
            active.select();
          } else if (editable) {
            window.getSelection()?.selectAllChildren(editable);
          } else {
            keyboardShortcuts.runCommand("selection.selectAll");
          }
          break;
        }
        case "newProject":
          // Onboarding is retired by the #/new flow once the project exists, so a cancel keeps it.
          void ensureEditorInitialized();
          window.location.hash = "#/new";
          break;
        case "showWelcomeSetup": {
          useOnboardingStore.getState().reopenBand();
          const route = window.location.hash.split("?")[0];
          if (route !== "#/welcome") window.location.hash = "#/welcome";
          break;
        }
        case "openLessons":
          useOnboardingStore.getState().showSheet("lessons");
          break;
        case "connectAgent":
          useOnboardingStore.getState().showSheet("agent");
          break;
        case "openLicenses": {
          // Tauri shell only (Electron main opens the folder itself and
          // never forwards this id): invoke the same global bridge the
          // menu-labels effect below uses. Rust resolves the bundled
          // licenses/ resource dir, so no path crosses the bridge.
          if ((bridge as any)?.__tauri !== true) break;
          const w = window as any;
          const invoke = w.__TAURI__?.core?.invoke ?? w.__TAURI_INTERNALS__?.invoke;
          if (typeof invoke !== "function") break;
          void invoke("open_licenses_dir").catch((error: unknown) => {
            reportRendererCrash({
              type: "open-licenses-error",
              message: error instanceof Error ? error.message : String(error),
            });
            useProjectStore.setState({
              error: "Could not open the licenses folder. Please try again.",
            });
          });
          break;
        }
        case "open":
          void withUserProjectCreation(() => openEditorProject())
            .then((opened) => {
              if (!opened) return;
              void ensureEditorInitialized();
              useOnboardingStore.getState().skip("user");
              window.location.hash = "#/editor";
            })
            .catch((error: unknown) => {
              reportRendererCrash({
                type: "project-open-error",
                message: error instanceof Error ? error.message : String(error),
              });
              useProjectStore.setState({
                error: "Could not open the project. Please try again.",
              });
            });
          break;
        case "export":
          window.dispatchEvent(new CustomEvent(`openreel:menu:${id}`));
          break;
        case "settings":
          useSettingsStore.getState().openSettings();
          break;
        case "collaborate":
          useCollabStore.getState().openDialog();
          break;
        case "projectManager":
          useProjectManagerStore.getState().setOpen(true);
          break;
        case "managePlugins":
          usePluginManagerStore.getState().setOpen(true);
          break;
      }
    });
  }, []);

  // Tauri shell only: mirror Electron's installApplicationMenu(platform,
  // onAction, locale) rebuild-on-locale-change. Push the current i18n labels
  // (keys = the English strings, as in apps/desktop/src/main/app-menu.ts) to
  // Rust `menu_set_labels`, which rebuilds the native menu with the same ids
  // and accelerators. Fires on mount (initial locale) and on every
  // languageStore change -- including the refresh after the dictionary chunk
  // loads, so the first push may still carry English/zhCNCore labels and the
  // retry right after carries the real translations. Electron is untouched:
  // its main process rebuilds from `language.set` (see i18n/init.ts).
  useEffect(() => {
    const w = window as any;
    if (w.openreel?.__tauri !== true) return;
    const invoke = w.__TAURI__?.core?.invoke ?? w.__TAURI_INTERNALS__?.invoke;
    if (typeof invoke !== "function") return;
    const push = () => {
      const locale = languageStore.getLocale();
      const t = (source: string) => translate(locale, source);
      void invoke("menu_set_labels", {
        labels: {
          file: t("File"),
          edit: t("Edit"),
          effects: t("Effects"),
          view: t("View"),
          window: t("Window"),
          help: t("Help"),
          about: t("About OpenReel"),
          items: {
            newProject: t("New Project"),
            open: t("Open…"),
            export: t("Export…"),
            projectManager: t("Project Manager…"),
            collaborate: t("Collaborate…"),
            undo: t("Undo"),
            redo: t("Redo"),
            selectAll: t("Select All"),
            settings: t("Settings…"),
            managePlugins: t("Manage Plugins…"),
            reload: t("Reload"),
            forceReload: t("Force Reload"),
            toggleDevTools: t("Toggle Developer Tools"),
            togglefullscreen: t("Toggle Full Screen"),
            minimize: t("Minimize"),
            close: t("Close"),
            showWelcomeSetup: t("Welcome & Setup…"),
            openLessons: t("Learn OpenReel…"),
            connectAgent: t("Connect an AI Agent…"),
            openLicenses: t("Open Source Licenses"),
            quit: t("Quit"),
          },
        },
      }).catch(() => undefined);
    };
    push();
    return languageStore.subscribe(push);
  }, []);

  // Files the OS opened with the app (double-click, Open With, a second launch with a file): a project opens, caption
  // files are imported into the open project (or into the one the user picks). Loaded only when a file arrives.
  useEffect(() => {
    const api = window.openreel?.openFiles;
    if (!api) return;
    const deliver = (items: Array<{ kind: "project" | "captions"; path: string }>) => {
      if (!items.length) return;
      void import("../services/open-files")
        .then((m) => m.handleOpenedFiles(items))
        .catch((error: unknown) => reportRendererCrash({ type: "open-file-error", message: error instanceof Error ? error.message : String(error) }));
    };
    const off = api.onOpen?.(deliver);
    void api.take?.().then(deliver).catch(() => undefined);
    return off;
  }, []);

  // MCP clients can create or open a project while the start screen is shown.
  useEffect(
    () =>
      useProjectStore.subscribe((state, previous) => {
        if (
          !state.hasOpenProject ||
          (previous.hasOpenProject && state.project.id === previous.project.id)
        )
          return;
        if (isWelcomeRoute(window.location.hash)) {
          // An MCP client created or opened a project while the welcome UI (band or a sheet) was up:
          // retire onboarding quietly (skippedBy "agent") and flip to the editor.
          handleProjectOpenedOnWelcomeRoute();
          void ensureEditorInitialized();
          window.location.hash = "#/editor";
        }
      }),
    [],
  );

  // Forward uncaught renderer errors + unhandled rejections to the native crash
  // collector so editor-side faults are captured alongside main-process crashes.
  useEffect(() => installRendererCrashHandlers(), []);

  // Serve main-process MCP tool calls against the live editor so external MCP
  // clients drive the open project through the same tool layer as the chat panel.
  // Also back the export_* job tools with a runner that renders via the export
  // engine to a local file (the app's export folder, or the agent's outputPath inside the allowed
  // roots) and returns its path, size and SHA-256. Nothing is uploaded.
  // The registration itself (lazy agent-stack load) lives in
  // `registerDesktopMcpHandler` above so the Tauri shell can reuse the exact
  // same execution path through a different transport; see
  // `./tauri-mcp-handler`.
  useEffect(() => {
    // Tauri shell: install the Tauri transport instead of the Electron
    // `openreel.mcp.onRequest` stub (which listens on a channel Rust never
    // emits), so a tool call never executes twice. Loaded dynamically to
    // skip its transport code on Electron/web (and avoid a static cycle:
    // `tauri-mcp-handler` imports `registerDesktopMcpHandler` from here).
    if ((window.openreel as any)?.__tauri) {
      let cancelled = false;
      let unsubscribe: (() => void) | undefined;
      void import("./tauri-mcp-handler")
        .then(({ installTauriMcpHandler }) => {
          const off = installTauriMcpHandler();
          if (cancelled) off();
          else unsubscribe = off;
        })
        .catch((error) => {
          console.warn("[desktop] Tauri MCP handler failed to load", error);
        });
      return () => {
        cancelled = true;
        unsubscribe?.();
      };
    }
    const onRequest = window.openreel?.mcp?.onRequest;
    if (!onRequest) return;
    return registerDesktopMcpHandler((handler) => onRequest(handler));
  }, []);

  // Answer the native unsaved-changes guard on window close / quit: report
  // dirty state and flush pending changes on request.
  useEffect(() => {
    const lifecycle = window.openreel?.lifecycle;
    if (!lifecycle) return;
    const offQuery = lifecycle.onQueryUnsaved?.(() =>
      autoSaveManager.hasUnsavedChanges(
        useProjectStore.getState().getFullProject(),
      ),
    );
    const offFlush = lifecycle.onFlush?.(() =>
      useProjectStore.getState().forceSave(),
    );
    return () => {
      offQuery?.();
      offFlush?.();
    };
  }, []);

  return (
    <div
      className="isolate flex h-screen w-screen flex-col overflow-hidden bg-bg text-fg"
      data-testid="desktop-app"
    >
      {!editorRoute && (
        <div
          className="flex h-11 shrink-0 items-center justify-end border-b border-border bg-bg-1"
          style={{ WebkitAppRegion: "drag" } as React.CSSProperties}
          data-tauri-drag-region="true"
        >
          <WindowControls
            platform={
              /Mac/i.test(navigator.platform)
                ? "darwin"
                : /Win/i.test(navigator.platform)
                  ? "win32"
                  : "linux"
            }
          />
        </div>
      )}
      <div className="min-h-0 flex-1">
        <ErrorBoundary
          onError={(error, info) =>
            reportRendererCrash({
              type: "react-error",
              message: error.message,
              stack: error.stack,
              context: { componentStack: info.componentStack },
            })
          }
        >
          <App />
        </ErrorBoundary>
      </div>
      <UpdateBanner />
      {sheetRequested && (
        <Suspense fallback={null}>
          <OnboardingHost />
        </Suspense>
      )}
    </div>
  );
}
