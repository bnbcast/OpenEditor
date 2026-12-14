/**
 * Tauri shell bridge shim: installs `window.openreel` (same shape as the
 * Electron preload in apps/desktop/src/preload/index.ts) from Tauri's
 * global API, so the existing desktop code paths run unchanged in a Tauri
 * webview. No-op everywhere else (web, mobile, Electron).
 *
 * Global API, not `@tauri-apps/api`: with `app.withGlobalTauri = true` the
 * Rust shell injects `window.__TAURI__` (core.invoke, event.listen,
 * dialog.open/save, window.getCurrentWindow). That needs no npm dependency,
 * so web/mobile/Electron builds and their frozen lockfiles are untouched.
 * `window.__TAURI_INTERNALS__` (always present in a Tauri webview) is the
 * fallback invoke/event source when the global surface is absent.
 *
 * Rust contract (reconciled against the actual shell build: every
 * `#[tauri::command]` under apps/desktop-tauri/src-tauri/src, as registered
 * in the single `generate_handler!` list in src/lib.rs): invoke names are
 * the Rust fn names (onboarding_get_state, fs_read_file_text,
 * rendercache_set_settings, watch_add, plughost_ui_spawn, ...); arguments
 * use Tauri's camelCase keys for the Rust snake_case parameters (scalar
 * preload payloads keep their preload keys such as `{ path }`; a single
 * opaque preload payload is passed through as the invoke args object where
 * the Rust side takes one). Push events use the names the Rust side
 * actually emits (openfiles://opened, menu://action,
 * openreel:query-unsaved, ...); the rest still reuse the Electron channel
 * names until their Rust emitters land.
 *
 * Shim methods whose operation has NO Rust counterpart in the current
 * build (e.g. microphone_open_settings, ...) keep their assumed invoke
 * names but route through invokeOrUnavailable below, which turns
 * Tauri's "command not found" rejection into a structured
 * `unavailable: <name>` Error matching callers' bypass handling.
 * (Methods whose commands are now registered — ingest_*,
 * media_browser_*, mcp_files_* / mcp_app_info — share that wrapper
 * where used, but it is transparent on success.)
 *
 * Known gaps (backend / transport / registration work, not just this shim):
 * - export.start transfers a MessagePort in Electron
 *   (native-ffmpeg-backend awaits it); here it is a plain invoke resolving
 *   { jobId } only. The dialog/serial path has a Tauri transport
 *   (services/tauri-export-backend.ts over the registered export_pipe
 *   commands), and parallel video segments have one too
 *   (services/tauri-segment-backend.ts, T81, wired in segment-worker.ts
 *   via createTauriSegmentBackendIfTauri, with the Electron
 *   NativeFFmpegBackend segment mode as the off-Tauri fallback).
 * - plughost live is implemented single-step (plughost-tauri-live.ts
 *   manufactures a page-side MessagePort; Rust open/send/close/stats are
 *   registered). Multi-step racks still fail closed (steps !== 1 ->
 *   kind: "failed"; T103) and per-block parameter lanes are unimplemented
 *   (no plughost_live_set command).
 * - exportSegments: the T42 session backend (commands/export_segments.rs)
 *   is registered and managed in lib.rs (T74), including
 *   `export_segments_join` (T76), so all eight shim session commands (the
 *   seven session commands plus join(), via invokeOrUnavailable) are
 *   invocable. Remaining gaps are in the Rust store, not registration:
 *   it tracks no per-segment completion and emits no `progress` events
 *   (join emits `done` on success but only checks the planned segment
 *   files exist), and no caller in apps/web/src invokes join() yet --
 *   parallel-segment-export.ts waits for `done`.
 * - Load failures before this bridge installs (the entry chunk itself
 *   missing) are undetectable from JS: Tauri 2 has no did-fail-load event
 *   (see `ui_show_load_error` in commands/window.rs). Detection installed
 *   below covers a `__openreelBootError` flag and later <script> resource
 *   failures only, deduped to one dialog per page.
 * - ingest proxy/copy: fully wired — commands/ingest.rs exists,
 *   `pub mod ingest;` is declared in commands/mod.rs, lib.rs registers
 *   all eleven ingest_* commands (resolve_folders, proxy
 *   enqueue/list/cancel/retry_failed/ack/set_concurrency, copy
 *   enqueue/to-project, pick_folder, scan_folder) and calls
 *   start_ingest_queue in setup, so the shim methods are invocable
 *   (invokeOrUnavailable is transparent on success). stat/readProxy
 *   ride the registered media.rs ingest_stat/ingest_read_bytes.
 * - mediaBrowser remaining (filmstrip/preview/prepareImport/probeClip/
 *   readXmp/writeSidecar): all six media_browser_* commands are
 *   implemented in commands/media.rs (T57) and registered in lib.rs, so
 *   they are invocable via invokeOrUnavailable (transparent on success);
 *   preview returns a cache path, which the shim already materialises
 *   via ingest_read_bytes.
 * - fs.pathForFile / export.pathForFile have no direct Tauri equivalent
 *   (webview File objects carry no disk path), so installTauriBridge keeps
 *   a best-effort drag-drop registry: Tauri drag-drop event paths paired
 *   with DOM drop File objects by order (name+size+lastModified key).
 *   Files that were never dropped that way resolve to "" like Electron
 *   does for in-memory blobs.
 * - updater is disabled in the Tauri shell for now (see below).
 * - Binary payloads (writeChunk, renderCache.put, export frame/audio
 *   chunks, ...) are normalized to Uint8Array over exactly their bytes
 *   before invoke (Rust `Vec<u8>` params deserialize from the JSON number
 *   array Tauri derives from it); very large payloads may later want
 *   dedicated streaming commands.
 */

import { closeTauriPlughostLive, openTauriPlughostLive } from "./plughost-tauri-live";

// Types are intentionally loose (any): this shim mirrors the Electron
// preload surface 1:1 and the authoritative shapes live in
// apps/web/src/types/global.d.ts (Window.openreel).
/* eslint-disable @typescript-eslint/no-explicit-any */

type Unlisten = () => void;

const PUBLIC_ORIGIN = "https://openreel-3pq.pages.dev";

export function installTauriBridge(): boolean {
  if (typeof window === "undefined") return false;
  const w = window as any;

  // Already installed by us, or Electron's preload already owns the bridge:
  // never clobber either.
  if (w.openreel?.__tauri === true) return true;
  if (w.openreel?.platform === "desktop") return false;

  // Build flag opt-out: VITE_OPENREEL_DESKTOP=0/false forces the shim off.
  // (Setting it to 1 alone installs nothing; Tauri globals are required.)
  const envFlag = import.meta.env.VITE_OPENREEL_DESKTOP as string | undefined;
  if (envFlag === "0" || envFlag === "false") return false;

  const tauri = w.__TAURI__;
  const internals = w.__TAURI_INTERNALS__;
  const invokeFn: ((cmd: string, args?: any) => Promise<any>) | undefined =
    tauri?.core?.invoke ?? internals?.invoke;
  if (typeof invokeFn !== "function") return false;

  const inv = (cmd: string, args?: any): Promise<any> =>
    invokeFn(cmd, args ?? {});

  // For shim methods with no Rust counterpart in the current shell build:
  // still invoke (a later build may register the command), but translate
  // Tauri's "command not found" rejection into a structured
  // Error("unavailable: <cmd>") (with .kind/.command attached) so callers'
  // bypass handling sees one stable shape instead of a framework string.
  // Any other error propagates unchanged.
  const invokeOrUnavailable = async (cmd: string, args?: any): Promise<any> => {
    try {
      return await inv(cmd, args);
    } catch (error) {
      const raw: any = error as any;
      const message =
        raw && typeof raw === "object" && typeof raw.message === "string" ? raw.message : String(error ?? "");
      const notFound = /not\s+found/i.test(message) && (/command/i.test(message) || message.includes(cmd));
      if (!notFound) throw error;
      const unavailable = new Error(`unavailable: ${cmd}`) as Error & { kind?: string; command?: string };
      unavailable.kind = "unavailable";
      unavailable.command = cmd;
      throw unavailable;
    }
  };

  // Binary payloads for Rust `Vec<u8>` params (fs_write_chunk,
  // export_write_frame, the audio-chunk writes, render_cache_put): Tauri's
  // JSON-shaped invoke deserializes those from a number array, and a bare
  // ArrayBuffer passed as-is may mangle on that path (see
  // export_segments.rs), so normalize every payload to a Uint8Array over
  // exactly the caller's bytes first -- views keep their byteOffset/length
  // instead of leaking the whole backing buffer.
  const toBytes = (value: ArrayBuffer | ArrayBufferView | number[]): Uint8Array => {
    if (value instanceof Uint8Array) return value;
    if (ArrayBuffer.isView(value)) return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
    if (Array.isArray(value)) return Uint8Array.from(value);
    return new Uint8Array(value);
  };

  // Tauri event payloads arrive as { event, payload }; the internals
  // callback may deliver the bare payload. Normalize both.
  const unwrap = (value: any): any =>
    value && typeof value === "object" && "event" in value && "payload" in value
      ? value.payload
      : value;

  // Subscribe to a Tauri event; never throws, so every onX bridge method is
  // boot-safe off a fully built shell (returns a no-op unsubscribe instead).
  const sub = (event: string, cb: (payload: any) => any): Unlisten => {
    const deliver = (value: any) => {
      try {
        const result = cb(unwrap(value));
        if (result && typeof result.catch === "function") {
          result.catch(() => undefined);
        }
      } catch {
        // A throwing subscriber must not break the bridge or other listeners.
      }
    };
    try {
      if (typeof tauri?.event?.listen === "function") {
        let cancelled = false;
        let unlisten: Unlisten | undefined;
        tauri.event
          .listen(event, deliver)
          .then((fn: Unlisten) => {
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
        // Capture invoke before the closures: narrowing of
        // `internals.invoke` does not survive into callbacks (TS2722).
        const internalsInvoke: (cmd: string, args?: any) => Promise<any> = internals.invoke;
        let cancelled = false;
        let listenerId: number | undefined;
        const handlerId = internals.transformCallback(deliver);
        internalsInvoke("plugin:event|listen", { event, handler: handlerId })
          .then((id: number) => {
            listenerId = id;
            if (cancelled) {
              internalsInvoke("plugin:event|unlisten", { event: id }).catch(() => undefined);
            }
          })
          .catch(() => undefined);
        return () => {
          cancelled = true;
          if (listenerId !== undefined) {
            internalsInvoke("plugin:event|unlisten", { event: listenerId }).catch(() => undefined);
          }
        };
      }
    } catch {
      // Fall through to the no-op unsubscribe.
    }
    return () => undefined;
  };

  const currentWindow = (): any => {
    try {
      return tauri?.window?.getCurrentWindow?.();
    } catch {
      return undefined;
    }
  };

  const firstPath = (value: any): string | null =>
    Array.isArray(value)
      ? typeof value[0] === "string"
        ? value[0]
        : null
      : typeof value === "string"
        ? value
        : null;
  const pathList = (value: any): string[] =>
    Array.isArray(value)
      ? value.filter((item) => typeof item === "string")
      : typeof value === "string"
        ? [value]
        : [];

  // Drag-drop path registry for fs.pathForFile / export.pathForFile.
  // Webview File objects carry no disk path, but one native drop reaches
  // the page twice: as a Tauri drag-drop event carrying the disk paths and
  // as a DOM dragover/drop carrying File objects. Neither side alone maps
  // one onto the other, so pair the two sides by position (the paths array
  // order corresponds to the files order -- best effort) under a
  // name+size+lastModified key. pathForFile is a synchronous registry
  // lookup; files that were never paired resolve to "".
  const dragDropPathByFileKey = new Map<string, string>();
  const dragDropPathByFile = new WeakMap<object, string>();
  let pendingDragDropPaths: string[] = [];
  let pendingDragDropFiles: any[] = [];
  let lastPairedDragDropPathsKey = "";

  const dragDropFileKey = (file: any): string | null => {
    if (!file || typeof file !== "object" || typeof file.name !== "string" || !file.name) return null;
    return `${file.name}\n${file.size ?? ""}\n${file.lastModified ?? ""}`;
  };

  const pairPendingDragDrop = (): void => {
    if (!pendingDragDropPaths.length || !pendingDragDropFiles.length) return;
    lastPairedDragDropPathsKey = pendingDragDropPaths.join("\n");
    const count = Math.min(pendingDragDropPaths.length, pendingDragDropFiles.length);
    for (let i = 0; i < count; i += 1) {
      const file = pendingDragDropFiles[i];
      const key = dragDropFileKey(file);
      if (key) dragDropPathByFileKey.set(key, pendingDragDropPaths[i]);
      try {
        dragDropPathByFile.set(file, pendingDragDropPaths[i]);
      } catch {
        // Non-object file-likes simply skip the identity entry.
      }
    }
    pendingDragDropPaths = [];
    pendingDragDropFiles = [];
  };

  const queueDragDropPaths = (paths: string[]): void => {
    if (!paths.length) return;
    // Tauri reports the same batch on enter and again on drop. Once a
    // batch has paired (via the DOM side), a duplicate delivery with no
    // files waiting must not linger and mis-pair with the next drag.
    if (!pendingDragDropFiles.length && paths.join("\n") === lastPairedDragDropPathsKey) return;
    pendingDragDropPaths = [...paths];
    pairPendingDragDrop();
  };

  const queueDragDropFiles = (files: any[]): void => {
    const seen = new Set<string>();
    const queued: any[] = [];
    for (const file of files ?? []) {
      const key = dragDropFileKey(file);
      if (!key || seen.has(key)) continue;
      seen.add(key);
      queued.push(file);
    }
    if (!queued.length) return;
    // Dragover repeats the same files; replace rather than accumulate so a
    // repeated event cannot pair stale entries with a later batch.
    pendingDragDropFiles = queued;
    pairPendingDragDrop();
  };

  // File-likes from a DOM DataTransfer (files, else items[].getAsFile()) or
  // a bare array/FileList-shaped value.
  const filesFromTransfer = (transfer: any): any[] => {
    if (!transfer) return [];
    try {
      if (transfer.files && typeof transfer.files.length === "number") {
        const files = Array.from(transfer.files);
        if (files.length) return files;
      }
    } catch {
      // Fall through to items.
    }
    try {
      if (transfer.items && typeof transfer.items.length === "number") {
        const files: any[] = [];
        for (const item of Array.from(transfer.items) as any[]) {
          if (item && typeof item.getAsFile === "function") {
            const file = item.getAsFile();
            if (file) files.push(file);
          }
        }
        return files;
      }
    } catch {
      return [];
    }
    return [];
  };

  const onTauriDragDropEvent = (value: any): void => {
    try {
      let payload = unwrap(value);
      if (
        payload &&
        typeof payload === "object" &&
        !Array.isArray(payload) &&
        !("paths" in payload) &&
        !("path" in payload) &&
        "payload" in payload
      ) {
        payload = payload.payload;
      }
      if (!payload) return;
      const type = typeof payload?.type === "string" ? payload.type.toLowerCase() : "";
      if (type === "leave" || type === "cancelled" || type === "canceled" || type === "dragleave") {
        pendingDragDropPaths = [];
        pendingDragDropFiles = [];
        return;
      }
      // hover/over carries only a position; enter/drop (or a payload with
      // no type at all) carries the paths -- enter seeds the pending batch
      // the DOM side pairs against, drop supersedes it with the same paths.
      if (type === "over" || type === "hover" || type === "dragover") return;
      const inlineFiles = [
        ...(Array.isArray(payload?.files) ? payload.files : []),
        ...filesFromTransfer(payload?.dataTransfer),
      ];
      if (inlineFiles.length) queueDragDropFiles(inlineFiles);
      const paths = [...pathList(payload?.paths ?? payload), ...pathList(payload?.path)];
      queueDragDropPaths([...new Set(paths)]);
    } catch {
      // Drag-drop observation must never break the bridge.
    }
  };

  const onDomDragDrop = (event: any): void => {
    try {
      const transfer = event?.dataTransfer;
      const inlinePaths = [...pathList(event?.paths), ...pathList(transfer?.paths), ...pathList(event?.path)];
      if (inlinePaths.length) queueDragDropPaths([...new Set(inlinePaths)]);
      const files = filesFromTransfer(transfer);
      queueDragDropFiles(files.length ? files : Array.isArray(event?.files) ? event.files : []);
    } catch {
      // Drag-drop observation must never break the bridge or app handlers.
    }
  };

  const pathForFile = (file: File): string => {
    try {
      if (!file || typeof file !== "object") return "";
      const byIdentity = dragDropPathByFile.get(file as unknown as object);
      if (byIdentity) return byIdentity;
      const key = dragDropFileKey(file);
      return key ? (dragDropPathByFileKey.get(key) ?? "") : "";
    } catch {
      return "";
    }
  };

  const registerDragDropRegistry = (): void => {
    // DOM side first (capture, so the registry is populated before app
    // drop handlers run): dragover/drop File objects, observed only --
    // never preventDefault/stopPropagation.
    try {
      if (typeof w.addEventListener === "function") {
        w.addEventListener("dragover", onDomDragDrop, true);
        w.addEventListener("drop", onDomDragDrop, true);
      }
    } catch {
      // The Tauri side below can still pair paths on its own.
    }
    // Tauri side: __TAURI__.webviewWindow.getCurrentWindow().onDragDropEvent,
    // with the webview/window getters as fallbacks. First source that
    // subscribes wins (registering two would double-deliver one drop).
    const subscribe = (target: any): boolean => {
      try {
        if (!target || typeof target.onDragDropEvent !== "function") return false;
        const result = target.onDragDropEvent(onTauriDragDropEvent);
        if (result && typeof result.catch === "function") result.catch(() => undefined);
        return true;
      } catch {
        return false;
      }
    };
    const sources: Array<() => any> = [
      () => tauri?.webviewWindow?.getCurrentWindow?.(),
      () => tauri?.webviewWindow?.getCurrentWebviewWindow?.(),
      () => tauri?.webview?.getCurrentWebview?.(),
      () => tauri?.window?.getCurrentWindow?.(),
    ];
    for (const source of sources) {
      try {
        const target = source();
        if (target && typeof target.then === "function") {
          target.then((resolved: any) => subscribe(resolved)).catch(() => undefined);
          return;
        }
        if (subscribe(target)) return;
      } catch {
        // Try the next source; the DOM listeners above remain a fallback.
      }
    }
  };

  // pluginId -> bundle path from `plughost_scan`, so plughost.liveOpen can
  // resolve a step's pluginId without rescanning on every open.
  const plughostPathById = new Map<string, string>();
  const resolvePlughostPath = async (pluginId: string): Promise<string | undefined> => {
    const cached = plughostPathById.get(pluginId);
    if (cached) return cached;
    try {
      const scanned: any = await inv("plughost_scan", {});
      const entries: any[] = Array.isArray(scanned?.plugins) ? scanned.plugins : Array.isArray(scanned) ? scanned : [];
      for (const entry of entries) {
        if (typeof entry?.id === "string" && entry.id && typeof entry?.path === "string" && entry.path) {
          plughostPathById.set(entry.id, entry.path);
        }
      }
    } catch {
      // Fall through: the caller maps a missing path to the unavailable bypass.
    }
    return plughostPathById.get(pluginId);
  };

  // Global dialog fallback for the pickers, used only when the matching
  // invoke command is unavailable (e.g. shell built without it yet).
  const KIND_EXTENSIONS: Record<string, string[]> = {
    video: ["mp4", "mov", "mkv", "webm", "avi", "mts", "m2ts", "mxf"],
    audio: ["wav", "mp3", "aac", "flac", "m4a", "ogg"],
    image: ["png", "jpg", "jpeg", "gif", "webp", "tiff", "tif", "bmp"],
  };

  // openFiles delivery (Rust openfiles.rs vs the renderer contract in
  // global.d.ts / DesktopApp): the pull command `openfiles_take_queued`
  // both RETURNS the queued batch and EMITS the same batch on
  // "openfiles://opened", and DesktopApp consumes both channels
  // (onOpen subscription + take()), so one batch can arrive twice.
  // `deliveredOpenPaths` is the per-session dedupe (by path) shared by
  // both channels: whichever delivery runs first claims each path and
  // the duplicate is filtered to []. Payloads are normalized to the
  // renderer's Array<{ kind: "project" | "captions", path }> either way:
  // Rust sends bare path strings (array, or wrapped as { paths }), and
  // the kind is re-derived from the extension using the Rust port's
  // project/caption lists (openfiles.rs PROJECT_EXTENSIONS /
  // CAPTION_EXTENSIONS). Media/raw extensions the Rust queue also admits
  // have no kind in the renderer type, so they are dropped here rather
  // than misrouted as a project. Already-classified { kind, path }
  // items pass through.
  type OpenFileItem = { kind: "project" | "captions"; path: string };
  const OPEN_PROJECT_EXTENSIONS = new Set([".oreel", ".openreel", ".json"]);
  const OPEN_CAPTION_EXTENSIONS = new Set([
    ".srt",
    ".vtt",
    ".scc",
    ".mcc",
    ".stl",
    ".ttml",
    ".dfxp",
    ".sbv",
    ".itt",
  ]);
  const deliveredOpenPaths = new Set<string>();
  const classifyOpenPath = (path: string): OpenFileItem | null => {
    const base = path.slice(Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1);
    const dot = base.lastIndexOf(".");
    if (dot <= 0) return null;
    const ext = base.slice(dot).toLowerCase();
    if (OPEN_PROJECT_EXTENSIONS.has(ext)) return { kind: "project", path };
    if (OPEN_CAPTION_EXTENSIONS.has(ext)) return { kind: "captions", path };
    return null;
  };
  const normalizeOpenFiles = (value: any): OpenFileItem[] => {
    let unwrapped = value;
    while (unwrapped && typeof unwrapped === "object" && "event" in unwrapped && "payload" in unwrapped) {
      unwrapped = unwrapped.payload;
    }
    const list: any[] = Array.isArray(unwrapped)
      ? unwrapped
      : typeof unwrapped === "string"
        ? [unwrapped]
        : Array.isArray(unwrapped?.paths)
          ? unwrapped.paths
          : Array.isArray(unwrapped?.items)
            ? unwrapped.items
            : Array.isArray(unwrapped?.files)
              ? unwrapped.files
              : [];
    const fresh: OpenFileItem[] = [];
    for (const entry of list) {
      const item: OpenFileItem | null =
        typeof entry === "string"
          ? classifyOpenPath(entry)
          : entry && typeof entry === "object" && typeof entry.path === "string"
            ? entry.kind === "project" || entry.kind === "captions"
              ? { kind: entry.kind, path: entry.path }
              : classifyOpenPath(entry.path)
            : null;
      if (!item || deliveredOpenPaths.has(item.path)) continue;
      deliveredOpenPaths.add(item.path);
      fresh.push(item);
    }
    return fresh;
  };

  // B5: concurrent save dialogs (e.g. export + sidecar writers) race on
  // the native dialog; serialize fs.showSaveDialog through this FIFO
  // promise chain so at most one runs at a time and each caller gets its
  // own independent result. The chain itself never rejects (the caller-
  // facing promise does), so one failed/cancelled dialog cannot poison
  // or stall later ones. showOpenDialog is deliberately NOT put on this
  // chain: an open dialog started from within a save flow would then
  // deadlock waiting for the save that is waiting for it.
  let saveDialogChain: Promise<void> = Promise.resolve();
  const enqueueSaveDialog = <T>(task: () => Promise<T>): Promise<T> => {
    const result = saveDialogChain.then(() => task());
    saveDialogChain = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  };

  const bridge: any = {
    platform: "desktop",
    __tauri: true,
    appleSiliconDownload: undefined,
    publicOrigin: PUBLIC_ORIGIN,
    // Electron computes this synchronously in the main process; Tauri has no
    // synchronous IPC, so derive it from the e2e build flag instead.
    automation: import.meta.env.VITE_OPENREEL_E2E === "1",

    onboarding: {
      // Rust (commands/onboarding.rs): onboarding_get_state /
      // onboarding_set_state(state) -- `{ state }`, not the mirror spread.
      get: () => inv("onboarding_get_state"),
      set: (mirror: any) => inv("onboarding_set_state", { state: mirror }),
    },
    language: {
      set: (payload: any) => inv("language_set", payload),
    },
    ollama: {
      probe: () => inv("ollama_probe"),
    },
    microphone: {
      // Rust `microphone_permission_status` queries the real Windows
      // microphone consent via WinRT `DeviceAccessInformation` (the same API
      // Electron's getMediaAccessStatus uses on win32; see desktop-tauri
      // commands/services.rs) and already returns contract values. The
      // "unknown" -> "not-determined" mapping below is kept defensively for
      // any Rust build that still reports Electron's unknown state, mirroring
      // Electron main's readMicrophoneAccess(). The Rust request command
      // returns the same status value, so it gets the same mapping.
      status: async () => {
        const status = await inv("microphone_permission_status");
        return status === "unknown" ? "not-determined" : status;
      },
      request: async () => {
        const status = await inv("microphone_permission_request");
        return status === "unknown" ? "not-determined" : status;
      },
      // Rust `microphone_open_settings` (services.rs) opens the OS
      // microphone privacy-settings pane.
      openSettings: () => inv("microphone_open_settings"),
    },
    samples: {
      list: () => inv("samples_list"),
      get: (id: string) => inv("samples_get", { id }),
    },
    fonts: {
      // No Rust counterpart: services.rs ports fonts_list (a new Tauri-side
      // listing), not Electron's brotliDecompress.
      brotliDecompress: (data: Uint8Array) => invokeOrUnavailable("fonts_brotli_decompress", { data }),
    },

    probeHardware: () => inv("probe_hardware"),

    openFiles: {
      // Rust (openfiles.rs): pull command openfiles_take_queued; the push
      // event is "openfiles://opened" with a Vec<String> paths payload.
      // Both channels carry the same batch (the Rust command emits while
      // it returns), so both go through normalizeOpenFiles, whose shared
      // delivered-path set makes the second delivery a no-op. Subscribing
      // never throws, so this stays boot-safe off a shell without it.
      take: async () => normalizeOpenFiles(await inv("openfiles_take_queued")),
      onOpen: (cb: any) => sub("openfiles://opened", (payload: any) => cb(normalizeOpenFiles(payload))),
      // Alias matching the name used in the migration notes.
      onOpenFiles: (cb: any) => sub("openfiles://opened", (payload: any) => cb(normalizeOpenFiles(payload))),
    },
    // Rust (menu.rs) re-emits native menu actions as "menu://action" with
    // the plain action-id string payload. Subscribing never throws, so this
    // stays boot-safe off a shell built without the menu.
    onMenuAction: (cb: any) => sub("menu://action", cb),

    fs: {
      // Serialized via enqueueSaveDialog (see above): concurrent calls
      // queue FIFO, including the global-dialog fallback, so two native
      // save dialogs never overlap. opts are snapshotted at call time so
      // a queued call cannot observe later caller mutation.
      showSaveDialog: (opts: any) => {
        const defaultPath = opts?.defaultPath;
        const filters = opts?.filters;
        return enqueueSaveDialog(async () => {
          try {
            // Rust (commands/fs.rs): fs_save_dialog(defaultPath?, filters?).
            return (await inv("fs_save_dialog", { defaultPath, filters })) ?? null;
          } catch (error) {
            if (typeof tauri?.dialog?.save === "function") {
              return (await tauri.dialog.save({ defaultPath, filters })) ?? null;
            }
            throw error;
          }
        });
      },
      // NOT serialized (see enqueueSaveDialog note): kept off the save
      // chain so an open dialog from within a save flow cannot deadlock.
      showOpenDialog: async (opts: any) => {
        try {
          // Rust fs_show_open_dialog takes { filters } only.
          return firstPath(await inv("fs_show_open_dialog", { filters: opts?.filters }));
        } catch (error) {
          if (typeof tauri?.dialog?.open === "function") {
            return firstPath(await tauri.dialog.open({ multiple: false, filters: opts?.filters }));
          }
          throw error;
        }
      },
      // Rust fs_read_file returns BYTES (fs.rs header: the shim must not map
      // the text readFile onto it); the utf8 text read is fs_read_file_text.
      readFile: (p: string) => inv("fs_read_file_text", { path: p }),
      readFileBytes: (p: string) => inv("fs_read_file_bytes", { path: p }),
      tempFilePath: (ext: string, persist?: boolean) => inv("fs_temp_file_path", { ext, persist }),
      releaseTemp: (p: string) => inv("fs_release_temp", { path: p }),
      // Rust (commands/fs.rs): fs_rename(fromPath, toPath) is a plain std::fs::rename;
      // fs_exists(path) never errors (false when absent).
      rename: (fromPath: string, toPath: string) => inv("fs_rename", { fromPath, toPath }),
      exists: (p: string) => inv("fs_exists", { path: p }),
      // No Rust counterpart yet (fs.rs "Gaps": project locks need Tauri
      // State + lifecycle hooks; deliberately not faked there).
      lockProject: (p: string) => invokeOrUnavailable("fs_lock_project", { path: p }),
      unlockProject: (p: string) => invokeOrUnavailable("fs_unlock_project", { path: p }),
      // Rust fs_write_file takes `bytes: Vec<u8>`; the string variant is
      // fs_write_file_text(path, data).
      writeFile: (p: string, data: string) => inv("fs_write_file_text", { path: p, data }),
      openWrite: (p: string) => inv("fs_open_write", { path: p }),
      // Rust fs_write_chunk(handle_id, data: Vec<u8>, position): normalize
      // an ArrayBuffer payload to Uint8Array so it cannot mangle in invoke.
      writeChunk: (handleId: string, data: ArrayBuffer | Uint8Array, position: number) =>
        inv("fs_write_chunk", { handleId, data: toBytes(data), position }),
      closeWrite: (handleId: string) => inv("fs_close_write", { handleId }),
      abortWrite: (handleId: string) => inv("fs_abort_write", { handleId }),
      revealInFolder: (p: string) => inv("fs_reveal_in_folder", { path: p }),
      // Rust (commands/fs.rs, registered in lib.rs): fs_remove(path, recursive?, force?).
      remove: (p: string) => inv("fs_remove", { path: p }),
      pickFiles: async (opts?: any) => {
        try {
          return await inv("fs_pick_files", opts ?? {});
        } catch (error) {
          if (typeof tauri?.dialog?.open === "function") {
            const filters = Array.isArray(opts?.kinds)
              ? opts.kinds.flatMap((kind: string) =>
                  (KIND_EXTENSIONS[kind] ?? []).length
                    ? [{ name: kind, extensions: KIND_EXTENSIONS[kind] }]
                    : [],
                )
              : undefined;
            const paths = pathList(
              await tauri.dialog.open({
                title: opts?.title,
                multiple: opts?.multiple !== false,
                ...(filters?.length ? { filters } : {}),
              }),
            );
            return { canceled: paths.length === 0, paths };
          }
          throw error;
        }
      },
      pickProject: async () => {
        try {
          return firstPath(await inv("fs_pick_project"));
        } catch (error) {
          if (typeof tauri?.dialog?.open === "function") {
            return firstPath(
              await tauri.dialog.open({
                multiple: false,
                filters: [{ name: "OpenReel Project", extensions: ["oreel", "json"] }],
              }),
            );
          }
          throw error;
        }
      },
      // Synchronous registry lookup (see registerDragDropRegistry): the
      // disk path of a dropped File, or "" when not on disk / never dropped.
      pathForFile,
    },

    ingest: {
      // Rust (commands/ingest.rs): all eleven ingest_* commands below are
      // registered in lib.rs (ingest_resolve_folders, the ingest_proxy_*
      // queue commands, ingest_copy_to_project / ingest_copy_enqueue,
      // ingest_pick_folder, ingest_scan_folder) and the shim methods ride
      // invokeOrUnavailable, transparent on success. stat/readProxy below
      // still ride media.rs's ingest_stat/ingest_read_bytes. Deliberate
      // divergences (ingest.rs header): no ffmpeg priority lowering, and
      // stale-.part sweeping uses the 10-minute mtime rule only (no
      // pid-liveness fast path).
      resolveFolders: (args: any) => invokeOrUnavailable("ingest_resolve_folders", args),
      enqueueProxies: (args: any) => invokeOrUnavailable("ingest_proxy_enqueue", args),
      listProxyJobs: (projectId: string) => invokeOrUnavailable("ingest_proxy_list", { projectId }),
      cancelProxyJobs: (ids: string[]) => invokeOrUnavailable("ingest_proxy_cancel", { ids }),
      retryFailedProxyJobs: (projectId: string) => invokeOrUnavailable("ingest_proxy_retry_failed", { projectId }),
      ackProxyJobs: (ids: string[]) => invokeOrUnavailable("ingest_proxy_ack", { ids }),
      setProxyConcurrency: (concurrency: number) => invokeOrUnavailable("ingest_proxy_set_concurrency", { concurrency }),
      onProxyEvent: (cb: any) => sub("openreel:ingest:proxyEvent", cb),
      // Rust ingest_stat takes a single { path } (media.rs) and returns
      // { size, mtimeMs, isFile }; the renderer contract is a per-path
      // { exists, size } record, so fan out per path (fs_exists for the
      // exists flag, which ingest_stat's zeroed missing-file result cannot
      // express for empty files).
      stat: async (paths: string[]) => {
        const entries = await Promise.all(
          (paths ?? []).map(async (p) => {
            const [exists, meta] = await Promise.all([
              inv("fs_exists", { path: p }).catch(() => false),
              inv("ingest_stat", { path: p }).catch(() => null),
            ]);
            const entry = {
              exists: exists === true,
              size: typeof meta?.size === "number" ? meta.size : 0,
            };
            return [p, entry] as const;
          }),
        );
        return Object.fromEntries(entries);
      },
      // Rust (media.rs): ingest_read_bytes { path, maxBytes? } -> raw bytes.
      // Note: no Electron-side video-extension gate in the Rust port.
      readProxy: (path: string) => inv("ingest_read_bytes", { path }),
      copyToProject: (args: any) => invokeOrUnavailable("ingest_copy_to_project", args),
      enqueueCopies: (args: any) => invokeOrUnavailable("ingest_copy_enqueue", args),
      onCopyProgress: (cb: any) => sub("openreel:ingest:copyProgress", cb),
      pickFolder: (args?: any) => invokeOrUnavailable("ingest_pick_folder", args ?? {}),
      scanFolder: (args: any) => invokeOrUnavailable("ingest_scan_folder", args),
    },

    projectManager: {
      // Rust (commands/project.rs): project_estimate { projectJsonPathOrValue,
      // mode } / project_start { jobId, projectPath, targetDir, mode } /
      // project_cancel { jobId }. The renderer passes
      // { projectJson, options: { mode, ... }, destParent }; project_start
      // needs a jobId, which the renderer contract leaves to main -- mint
      // one here (project_cancel/progress correlation keys off it).
      estimate: (args: any) =>
        inv("project_estimate", {
          projectJsonPathOrValue: args?.projectJsonPathOrValue ?? args?.projectJson,
          mode: args?.mode ?? args?.options?.mode,
        }),
      start: (args: any) =>
        inv("project_start", {
          jobId:
            args?.jobId ??
            (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
              ? crypto.randomUUID()
              : `job-${Date.now()}-${Math.random().toString(36).slice(2)}`),
          projectPath: args?.projectPath ?? args?.projectJson,
          targetDir: args?.targetDir ?? args?.destParent,
          mode: args?.mode ?? args?.options?.mode,
        }),
      cancel: (jobId: string) => inv("project_cancel", { jobId }),
      onEvent: (cb: any) => sub("openreel:projectManager:event", cb),
    },

    mediaBrowser: {
      // Rust (commands/media.rs): media_places / media_list { path } /
      // media_thumbnail { path, atSecs?, width? } (renderer `time` -> atSecs).
      places: () => inv("media_places"),
      // Rust media_list takes { path } only (renderer `rawFolders` is dropped:
      // no card/clip grouping there yet) and returns entries with `modifiedMs`
      // and no `id`; the renderer contract is { id: path, mtimeMs, ... }.
      list: async (args: any) => {
        const listing: any = await inv("media_list", {
          path: typeof args === "string" ? args : args?.path,
        });
        if (!listing || typeof listing !== "object") return listing;
        const entries = (Array.isArray(listing.entries) ? listing.entries : []).map((entry: any) => ({
          id: entry?.id ?? entry?.path,
          kind: entry?.kind,
          name: entry?.name,
          path: entry?.path,
          size: entry?.size ?? 0,
          mtimeMs: entry?.mtimeMs ?? entry?.modifiedMs ?? 0,
          ...(entry?.mediaType ? { mediaType: entry.mediaType } : {}),
          ...(entry?.clip ? { clip: entry.clip } : {}),
        }));
        return { ...listing, entries };
      },
      // Rust media_thumbnail returns the cached PNG's absolute path; the
      // renderer contract is a data URL (or null, as Electron's thumbnailOf).
      // Materialise the PNG bytes via ingest_read_bytes and base64 them.
      thumbnail: async (args: any) => {
        let png: any;
        try {
          png = await inv("media_thumbnail", {
            path: typeof args === "string" ? args : args?.path,
            atSecs: typeof args === "object" ? args?.time ?? args?.atSecs : undefined,
            width: typeof args === "object" ? args?.width : undefined,
          });
        } catch {
          return null;
        }
        if (!png) return null;
        if (typeof png === "string" && png.startsWith("data:")) return png;
        try {
          const bytes = typeof png === "string" ? toBytes(await inv("ingest_read_bytes", { path: png })) : toBytes(png);
          let binary = "";
          for (let i = 0; i < bytes.length; i += 0x8000) {
            binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
          }
          return `data:image/png;base64,${btoa(binary)}`;
        } catch {
          return null;
        }
      },
      // T57 commands landed in media.rs (media_browser_*) with the Electron
      // preload arg shapes, but are not yet in lib.rs's generate_handler!
      // list, so they stay on invokeOrUnavailable until registration lands:
      // callers then see the structured `unavailable: <cmd>` error (panel /
      // service catch it to null or a toast) instead of Tauri's raw
      // "command not found", and the same calls succeed once registered.
      // probeClip is Rust's segment-summed probe (not single-file
      // probe_media): { duration, segmentDurations, width?, height?,
      // frameRate?, videoCodec? } already matches the renderer contract.
      filmstrip: async (args: any) => {
        const result: any = await invokeOrUnavailable("media_browser_filmstrip", {
          clip: typeof args === "object" ? args?.clip : undefined,
          path: typeof args === "string" ? args : args?.path,
          count: typeof args === "object" ? args?.count : undefined,
          width: typeof args === "object" ? args?.width : undefined,
        });
        // Rust also returns a tile-sheet `path`; the contract is frames only.
        return { duration: result?.duration, frames: result?.frames };
      },
      // Rust media_browser_preview returns { path, duration, truncated }
      // (the 360p mp4 in cache); the contract is { data, duration,
      // truncated } (media-browser.ts does `new Blob([preview.data])`).
      // Materialise the bytes from `path` via fs_read_file_bytes and
      // return them as a Uint8Array (a valid Blob part, like Electron's
      // ArrayBuffer data).
      preview: async (args: any) => {
        const result: any = await invokeOrUnavailable("media_browser_preview", {
          clip: typeof args === "object" ? args?.clip : undefined,
          path: typeof args === "string" ? args : args?.path,
        });
        const bytes =
          result?.data !== undefined && result?.data !== null
            ? toBytes(result.data)
            : toBytes(
                await inv("fs_read_file_bytes", {
                  path: typeof result === "string" ? result : result?.path,
                }),
              );
        return {
          data: bytes,
          duration: result?.duration,
          truncated: result?.truncated,
        };
      },
      prepareImport: (args: any) =>
        invokeOrUnavailable("media_browser_prepare_import", {
          clip: typeof args === "object" ? args?.clip : undefined,
          path: typeof args === "string" ? args : args?.path,
          src: typeof args === "object" ? args?.src : undefined,
          destDir: typeof args === "object" ? args?.destDir : undefined,
        }),
      probeClip: (args: any) =>
        invokeOrUnavailable("media_browser_probe_clip", {
          clip: typeof args === "object" ? args?.clip : undefined,
          path: typeof args === "string" ? args : args?.path,
        }),
      readXmp: (path: any) =>
        invokeOrUnavailable("media_browser_read_xmp", {
          path: typeof path === "string" ? path : path?.path,
        }),
      writeSidecar: (args: any) =>
        invokeOrUnavailable("media_browser_write_sidecar", {
          path: args?.path,
          fields: args?.fields ?? {},
        }),
    },

    plugins: {
      list: () => inv("plugins_list"),
      put: (id: string, files: Record<string, string>) => inv("plugins_put", { id, files }),
      remove: (id: string) => inv("plugins_remove", { id }),
      revealFolder: () => inv("plugins_reveal_folder"),
    },

    keychain: {
      get: (id: string) => inv("keychain_get", { id }),
      set: (id: string, value: string) => inv("keychain_set", { id, value }),
      delete: (id: string) => inv("keychain_delete", { id }),
    },

    // NOTE: Electron's start() also transfers a MessagePort the backend
    // streams frames over; Tauri has no equivalent yet (see header). This
    // resolves with the invoke result ({ jobId, rawYuv420? }) only. The
    // startPipe/writeFrame/endInput/cancelPipe methods below are the Tauri
    // frame transport (commands/export_pipe.rs, T21): services/
    // tauri-export-backend.ts prefers them over direct invoke.
    export: {
      start: (args: any) => inv("export_start", args),
      // Frame pipe (commands/export_pipe.rs): export_start_pipe(jobId, args)
      // argv verbatim (must contain `pipe:0`); export_write_frame(jobId,
      // frame) one raw frame per call -- the ack after write_all is the
      // backpressure; export_end_input(jobId) EOF; export_cancel_pipe(jobId).
      startPipe: (jobId: string, args: string[]) => inv("export_start_pipe", { jobId, args }),
      // Rust export_write_frame(job_id, frame: Vec<u8>): Uint8Array.from-style
      // normalization for callers handing over a bare ArrayBuffer.
      writeFrame: (jobId: string, frame: Uint8Array | ArrayBuffer) =>
        inv("export_write_frame", { jobId, frame: toBytes(frame) }),
      endInput: (jobId: string) => inv("export_end_input", { jobId }),
      cancelPipe: (jobId: string) => inv("export_cancel_pipe", { jobId }),
      // Probe / staged-audio commands (commands/export_probe.rs, T88,
      // registered in lib.rs): plain inv with the Rust camelCase params.
      // writeAudioWav/writeAudioChunk take the optional Rust `audioWavPath`
      // (the staged WAV's path; Rust mints its own temp path when omitted);
      // finishAudio accepts it for symmetry (Rust ignores it once the job
      // exists). Binary payloads go through toBytes (Vec<u8> params).
      writeAudioWav: (jobId: string, wav: ArrayBuffer, audioWavPath?: string) =>
        inv("export_write_audio_wav", { jobId, wav: toBytes(wav), ...(audioWavPath ? { audioWavPath } : {}) }),
      writeAudioChunk: (jobId: string, chunk: ArrayBuffer, position: number, audioWavPath?: string) =>
        inv("export_write_audio_chunk", {
          jobId,
          chunk: toBytes(chunk),
          position,
          ...(audioWavPath ? { audioWavPath } : {}),
        }),
      finishAudio: (jobId: string, audioWavPath?: string) =>
        inv("export_finish_audio", { jobId, ...(audioWavPath ? { audioWavPath } : {}) }),
      // Rust export_encode_dolby_audio(wav: Vec<u8>, codec, channels,
      // bitrateKbps, sampleRate, dialnorm) -> Vec<u8>: normalize the WAV
      // in and the encoded bytes out to the contract's ArrayBuffer.
      encodeDolbyAudio: async (args: any) => {
        const encoded: any = await inv("export_encode_dolby_audio", {
          wav: toBytes(args?.wav),
          codec: args?.codec,
          channels: args?.channels,
          bitrateKbps: args?.bitrateKbps,
          sampleRate: args?.sampleRate,
          dialnorm: args?.dialnorm,
        });
        const bytes = toBytes(encoded ?? new Uint8Array(0));
        return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
      },
      cancel: (jobId: string) => inv("export_cancel", { jobId }),
      probeSource: (path: string) => inv("export_probe_source", { path }),
      probeGopTypes: (path: string, startTime: number, frames: number) =>
        inv("export_probe_gop_types", { path, startTime, frames }),
      probeAudioSource: (path: string) => inv("export_probe_audio_source", { path }),
      // Rust export_prepare_audio_copy(jobId, plan) resolves { declined }
      // when the audio must be rendered instead (plan validation, and the
      // deferred smart-render session) -- the shape beginAudioCopy in
      // native-ffmpeg-backend.ts expects. Keep that shape if the command
      // itself is unavailable (unregistered in an older shell, or an
      // `unavailable:` Err): map it to { declined } so the caller renders
      // and encodes instead of throwing. Other errors (e.g. SOURCE_CHANGED
      // from a fuller backend) still propagate.
      prepareAudioCopy: async (jobId: string, plan: any) => {
        try {
          return await inv("export_prepare_audio_copy", { jobId, plan });
        } catch (error) {
          const raw: any = error as any;
          const message =
            raw && typeof raw === "object" && typeof raw.message === "string" ? raw.message : String(error ?? "");
          const unavailable =
            /unavailable/i.test(message) ||
            (/not\s+found/i.test(message) && (/command/i.test(message) || message.includes("export_prepare_audio_copy")));
          if (!unavailable) throw error;
          return { declined: message };
        }
      },
      // Rust export_copy_run(jobId, sourcePath?, sourceStart?,
      // outputStartFrame?, frames?, sourceSize?, sourceMtimeMs?,
      // sourceContentHash?) always Errs `unavailable: export_copy_run: ...`
      // (no smart-render session yet) -- unlike prepareAudioCopy there is
      // no { declined } shape here: the caller (native-ffmpeg-backend.ts
      // copyRun) expects { frames } or a throw (SOURCE_CHANGED retries,
      // anything else propagates), so plain inv surfaces that Err as-is.
      copyRun: (jobId: string, run: any) => inv("export_copy_run", { jobId, ...(run as object) }),
      // Same drag-drop registry lookup as fs.pathForFile.
      pathForFile,
    },

    aurora: {
      probe: async () => {
        try {
          return await inv("aurora_probe");
        } catch {
          return { available: false, reason: "unsupported-platform" };
        }
      },
      renderPreview: (args: any) => inv("aurora_render_preview", args),
      startPreviewSession: (args: any) => inv("aurora_start_preview_session", args),
      cancelPreviewSession: (sessionId: string) => inv("aurora_cancel_preview_session", { sessionId }),
      onPreviewEvent: (cb: any) => sub("openreel:aurora:previewEvent", cb),
      // Rust aurora_start_sequence_session always Errs the structured
      // AuroraUnavailable object ({ available: false, code:
      // "aurora_unavailable", reason, message }) -- invoke rejects with that
      // plain object, not an Error. Electron's client rejects
      // Error(message) for the same failure (see commands/aurora.rs), and
      // the sequence export callers assume that shape
      // (export-motion-frame.ts rethrows into render-queue-runner.ts, which
      // reads `error instanceof Error ? error.message : "Render job
      // failed."`). Normalize here, invokeOrUnavailable-style, so the
      // unavailable reason stays user-visible instead of collapsing to the
      // generic failure. NOT a resolve-decline like probe/prepareAudioCopy:
      // this caller requires `{ sessionId }` and would hang awaiting
      // sequence events from a session that never started. Other errors
      // propagate unchanged.
      startSequenceSession: async (args: any) => {
        try {
          return await inv("aurora_start_sequence_session", args);
        } catch (error) {
          const raw: any = error as any;
          if (
            raw !== null &&
            typeof raw === "object" &&
            raw.code === "aurora_unavailable" &&
            typeof raw.message === "string"
          ) {
            const unavailable = new Error(raw.message) as Error & {
              code?: string;
              reason?: string;
              available?: boolean;
            };
            unavailable.code = raw.code;
            if (typeof raw.reason === "string") unavailable.reason = raw.reason;
            unavailable.available = false;
            throw unavailable;
          }
          throw error;
        }
      },
      cancelSequenceSession: (sessionId: string) => inv("aurora_cancel_sequence_session", { sessionId }),
      onSequenceEvent: (cb: any) => sub("openreel:aurora:sequenceEvent", cb),
    },

    cloud: {
      // Rust (commands/cloud.rs): cloud_fetch { service, path, options? }
      // with options the nested preload object { method?, headers?, body?,
      // baseUrl? } (flattened top-level fields are also accepted there, but
      // nesting is the documented shape and preserves baseUrl).
      fetch: async (service: string, path: string, options?: any) => {
        const result: any = await inv("cloud_fetch", { service, path, ...(options ? { options } : {}) });
        if (!result || typeof result !== "object") return result;
        // Rust (commands/cloud.rs, T22) returns `body` as a JSON number
        // array (`Vec<u8>` over IPC); the preload contract (global.d.ts /
        // Electron preload, consumed by api-proxy.ts as
        // `new Response(result.body, …)`) is { status, statusText, headers,
        // body: ArrayBuffer }, so convert via Uint8Array before returning.
        // Already-binary bodies keep exactly their bytes.
        const { body } = result;
        const bytes = Array.isArray(body) ? Uint8Array.from(body) : toBytes(body ?? new Uint8Array(0));
        return {
          ...result,
          body: bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        };
      },
    },

    // Prefer the native global window API (invoke-backed internally);
    // fall back to the window.rs commands when it is unavailable:
    // win_minimize / win_maximize_toggle / win_close / win_is_maximized
    // (there is no generic window_control command in the Rust build).
    win: {
      minimize: async () => {
        const win = currentWindow();
        if (typeof win?.minimize === "function") return win.minimize();
        return inv("win_minimize");
      },
      toggleMaximize: async () => {
        const win = currentWindow();
        if (typeof win?.toggleMaximize === "function") return win.toggleMaximize();
        return inv("win_maximize_toggle");
      },
      // Alias under the name used in the migration notes.
      maximizeToggle: async () => {
        const win = currentWindow();
        if (typeof win?.toggleMaximize === "function") return win.toggleMaximize();
        return inv("win_maximize_toggle");
      },
      close: async () => {
        const win = currentWindow();
        if (typeof win?.close === "function") return win.close();
        return inv("win_close");
      },
      isMaximized: async () => {
        const win = currentWindow();
        if (typeof win?.isMaximized === "function") return win.isMaximized();
        return inv("win_is_maximized");
      },
    },

    media: {
      // Rust (commands/media_ops.rs, T273): all eight commands below now
      // exist there with the preload arg shapes (Tauri maps the Rust
      // snake_case params to these camelCase keys), so they ride plain
      // inv. (`pub mod media_ops;` is declared in commands/mod.rs and all
      // eight are registered in lib.rs's generate_handler!.)
      // probeAudioStreams is unchanged: probe_media's audioStreams items
      // already match the renderer contract field-for-field.
      generateProxy: (args: any) => inv("media_generate_proxy", args),
      transcode: (args: any) => inv("media_transcode", args),
      extractAudioWav: (args: any) => inv("media_extract_audio_wav", args),
      probeAudioStreams: async (args: any) => {
        // Rust (commands/media.rs): probe_media { path } -> MediaProbe
        // { audioStreams: [{ index, codec, channels, sampleRate, language? }] }.
        const probe: any = await inv("probe_media", { path: args?.path ?? args?.srcPath });
        return { streams: Array.isArray(probe?.audioStreams) ? probe.audioStreams : [] };
      },
      developRawStill: (args: any) => inv("media_develop_raw_still", args),
      fetchUrl: async (args: any) => {
        // Rust media_fetch_url { url, maxBytes? } -> { ok, status,
        // statusText, contentType, body, error?, path?, outPath? }.
        const result: any = await inv("media_fetch_url", args);
        if (!result || typeof result !== "object") return result;
        // `body` is a Rust Vec<u8> (JSON number array over IPC); the
        // preload contract (global.d.ts) is body: ArrayBuffer, so convert
        // exactly like cloud_fetch above. Extra path/outPath cache fields
        // pass through untouched.
        const { body } = result;
        const bytes = Array.isArray(body) ? Uint8Array.from(body) : toBytes(body ?? new Uint8Array(0));
        return {
          ...result,
          body: bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        };
      },
      nativeProbe: (args: any) => inv("media_native_probe", args),
      nativeFrame: async (args: any) => {
        // Rust media_native_frame { path, time, width?, quality?,
        // bitDepth? } -> OpenReelNativeFrame | null.
        const frame: any = await inv("media_native_frame", args);
        if (!frame || typeof frame !== "object") return frame;
        // `rgba` is a Rust Vec<u8> (JSON number array over IPC); the
        // preload contract (global.d.ts) is rgba: Uint8Array, consumed by
        // native-decode.ts (incl. a Uint16Array view for 16-bit frames,
        // which toBytes' fresh Uint8Array.from keeps 2-byte aligned).
        return { ...frame, rgba: toBytes(frame.rgba ?? new Uint8Array(0)) };
      },
      nativeStats: () => inv("media_native_stats"),
    },

    rigging: {
      probeBackend: () => inv("rigging_probe_backend"),
      rigHumanoidModel: (args: any) => inv("rigging_rig_humanoid_model", args),
    },

    // Auto-update is disabled in the Tauri shell: the banner never shows
    // (onStatus never fires) and download/install fail loudly if reached.
    updater: {
      onStatus: (_cb: any) => () => undefined,
      download: async () => {
        throw new Error("Auto-update is not available in the Tauri shell yet");
      },
      install: async () => {
        throw new Error("Auto-update is not available in the Tauri shell yet");
      },
    },

    crash: {
      // Fire-and-forget like Electron's send(): never throws into the app.
      report: (payload: any) => {
        void inv("crash_report", payload).catch(() => undefined);
      },
    },

    plughost: {
      // Rust plughost_scan takes no arguments (no force-rescan knob --
      // every scan re-walks the VST3 roots).
      scan: (_force?: boolean) => inv("plughost_scan"),
      // Rust counterparts exist and are registered in lib.rs
      // (commands/plughost.rs `plughost_unblock` / `plughost_cancel`):
      // unblock removes the plugin from the persisted blocklist and
      // rescans, and cancel flags an active render for cancellation
      // between blocks. Both still route through invokeOrUnavailable
      // below, which is transparent on success.
      unblock: (id: string) => invokeOrUnavailable("plughost_unblock", { id }),
      // Rust plughost_render { request: { pluginId, pluginPath?, state?,
      // values, automation, channels: number[][], sampleRate, jobId? },
      // jobId? } -> { available, ok, kind?, error?, message?, channels,
      // latencySamples }. The renderer contract (global.d.ts; Electron
      // RenderOutcome) is { ok: true, result: { channels, latencySamples } }
      // | { ok: false, kind: "unavailable" | "failed" | "cancelled",
      // message } with NO result on failure. Nest + convert channels here
      // (Float32Array does not survive Tauri's JSON invoke as Vec<f32>),
      // and map the Rust shape like describe/openUi below: a failure --
      // including "unavailable" (no helper binary in this build) -- must
      // never surface as a success result carrying the dry input Rust
      // echoes in `channels`. Stripping that echo here means
      // native-plugin-backend.ts throws NativePluginUnavailableError /
      // NativePluginRenderError / NativePluginCancelledError (Electron
      // bypass-and-report resp. fail-loudly semantics) instead of ever
      // returning unprocessed audio as a render. An invoke rejection
      // (command missing, bad args) propagates raw -- a loud failure,
      // never a quiet dry bypass.
      render: async (args: any) => {
        const res: any = await inv("plughost_render", {
          request: {
            pluginId: args?.pluginId ?? "",
            ...(typeof args?.pluginPath === "string" && args.pluginPath ? { pluginPath: args.pluginPath } : {}),
            ...(args?.state ? { state: args.state } : {}),
            values: args?.values ?? {},
            automation: args?.automation ?? {},
            channels: (Array.isArray(args?.channels) ? args.channels : []).map((channel: any) =>
              Array.from(channel ?? []),
            ),
            sampleRate: args?.sampleRate ?? 0,
            ...(args?.jobId ? { jobId: args.jobId } : {}),
          },
          jobId: args?.jobId,
        });
        if (res && typeof res === "object" && "available" in res) {
          if (res.available && res.ok && Array.isArray(res.channels)) {
            return {
              ok: true,
              result: {
                channels: res.channels.map((channel: any) => Float32Array.from(channel ?? [])),
                latencySamples: res.latencySamples ?? 0,
              },
            };
          }
          const kind =
            res.kind === "unavailable" || res.kind === "cancelled" || res.kind === "failed" ? res.kind : "failed";
          return { ok: false, kind, message: res.message ?? res.error ?? "the plugin failed" };
        }
        return res;
      },
      cancel: (jobId: string) => invokeOrUnavailable("plughost_cancel", { jobId }),
      // Rust plughost_describe { pluginPath, pluginId?, pluginState? } ->
      // { available, message?, latencySamples, tailSeconds, parameters,
      // state }; the renderer contract is { ok: true, ... } | { ok: false,
      // message }. Resolve pluginPath from the scan cache ("" when unknown:
      // the explicit pluginId still drives plugin_id_for_path in Rust).
      describe: async (pluginId: string, state?: string) => {
        const pluginPath = (await resolvePlughostPath(pluginId)) ?? "";
        const res: any = await inv("plughost_describe", { pluginPath, pluginId, pluginState: state });
        if (res && typeof res === "object" && "available" in res) {
          return res.available
            ? {
                ok: true,
                latencySamples: res.latencySamples,
                tailSeconds: res.tailSeconds,
                parameters: res.parameters,
                state: res.state ?? null,
              }
            : { ok: false, message: res.message ?? "Plugin unavailable." };
        }
        return res;
      },
      // Rust (commands/plughost.rs): plughost_ui_spawn { sessionId,
      // pluginPath, pluginId?, title?, pluginState?, values? } (empty
      // sessionId -> Rust mints `ui-<pid>`) ->
      // { available, message?, sessionId?, pid?, pluginPath }. The renderer
      // contract (global.d.ts openUi) is { ok: true, sessionId } |
      // { ok: false, message }; Electron main derived sessionId + bundle
      // path from pluginId, mirrored here via the scan cache.
      openUi: async (args: any) => {
        const pluginPath =
          (typeof args?.pluginPath === "string" && args.pluginPath ? args.pluginPath : undefined) ??
          (typeof args?.pluginId === "string" && args.pluginId
            ? await resolvePlughostPath(args.pluginId)
            : undefined) ??
          "";
        const res: any = await inv("plughost_ui_spawn", {
          sessionId: typeof args?.sessionId === "string" ? args.sessionId : "",
          pluginPath,
          pluginId: args?.pluginId,
          title: args?.title,
          pluginState: args?.state ?? args?.pluginState,
          values: args?.values,
        });
        if (res && typeof res === "object" && "available" in res) {
          return res.available && res.sessionId
            ? { ok: true, sessionId: res.sessionId }
            : { ok: false, message: res.message ?? "Plugin window unavailable." };
        }
        return res;
      },
      closeUi: (sessionId: string) => inv("plughost_ui_kill", { sessionId }),
      // Delegate to the Tauri live transport: it invokes plughost_live_open
      // in Rust and hands the renderer a MessagePort (via the same window
      // message Electron's preload uses), relayed over plughost_live_send.
      liveOpen: async (args: any) => {
        const steps: any[] = Array.isArray(args?.steps) ? args.steps : [];
        const firstStep = steps[0];
        const nonEmptyString = (value: any): string | undefined =>
          typeof value === "string" && value ? value : undefined;
        // Canonical shape (global.d.ts) carries pluginId per step; also
        // accept the flat pluginPath/pluginId spelling of the Rust invoke.
        const directPluginPath = nonEmptyString(args?.pluginPath) ?? nonEmptyString(firstStep?.pluginPath);
        const pluginId = nonEmptyString(firstStep?.pluginId) ?? nonEmptyString(args?.pluginId);

        let pluginPath = directPluginPath;
        if (!pluginPath && pluginId && steps.length <= 1) {
          pluginPath = await resolvePlughostPath(pluginId);
          if (!pluginPath) {
            return { ok: false, kind: "unavailable", message: "no plugin helper is available in this build" };
          }
        }

        const liveArgs =
          steps.length > 0
            ? args
            : {
                sessionId: args?.sessionId,
                steps: [
                  {
                    pluginId: pluginId ?? "",
                    effectId: nonEmptyString(args?.effectId) ?? "",
                    ...(args?.state ? { state: args.state } : {}),
                    values: args?.values ?? {},
                    automation: args?.automation ?? {},
                  },
                ],
                sampleRate: args?.sampleRate,
                blockFrames: args?.blockFrames,
              };
        return openTauriPlughostLive(liveArgs, {
          ...(pluginPath ? { pluginPath } : {}),
          pluginIdPath: (id: string) => plughostPathById.get(id),
        });
      },
      // Rust (commands/plughost_live.rs `plughost_live_set`, registered in
      // lib.rs's generate_handler!): merges params into the
      // session's stored values, which subsequent block frames carry instead
      // of {} -- values reach the plugin with the next block, as Electron's
      // LiveChain.setValues applies them. Single-plugin Rust sessions have
      // no stage to select, so effectId is unused, and automation lanes are
      // not evaluated on this path yet (the same known gap as live open).
      // Electron answers false for an unknown session and never throws here,
      // so an unknown session (or a failed invoke) resolves false (as
      // liveClose below).
      liveSet: async (sessionId: string, _effectId: string, values?: any, _automation?: any) => {
        try {
          return await inv("plughost_live_set", { sessionId, params: values ?? {} });
        } catch {
          return false;
        }
      },
      liveClose: async (sessionId: string) => {
        try {
          closeTauriPlughostLive(sessionId);
        } catch {
          // Local teardown is best-effort; still tell Rust below.
        }
        try {
          return await inv("plughost_live_close", { sessionId });
        } catch {
          return false;
        }
      },
      liveStats: (sessionId: string) => invokeOrUnavailable("plughost_live_stats", { sessionId }),
      onProgress: (cb: any) => sub("openreel:plughost:progress", cb),
      onScanProgress: (cb: any) => sub("openreel:plughost:scanProgress", cb),
      onUiEvent: (cb: any) => sub("openreel:plughost:uiEvent", cb),
    },

    renderCache: {
      // Rust (commands/render_cache.rs): rendercache_get_settings /
      // rendercache_set_settings { partial } / rendercache_clear
      // { scope: "all" | "project", projectId? } / rendercache_stats
      // (header there lists exactly these frontend equivalents), plus
      // render_cache_pick_scratch {} (T55, registered in lib.rs): the
      // AppHandle is injected, so no JS args; it runs the folder dialog
      // and returns Electron's { changed, error, settings } shape
      // verbatim (settings is the settings view { scratchDir,
      // isDefault, capBytes, freeBytes }), consumed pass-through by
      // RenderCachePanel with no transform. The per-project disk store
      // (open/put/get/delete/list/stat) is the render_cache_* frame family
      // in the same Rust file, also registered in lib.rs; its shapes match
      // the preload except get/usage, mapped below.
      getSettings: () => inv("rendercache_get_settings"),
      pickScratch: () => inv("render_cache_pick_scratch"),
      resetScratch: () => inv("rendercache_set_settings", { partial: { scratchDir: null } }),
      setCap: (capBytes: number) => inv("rendercache_set_settings", { partial: { capBytes } }),
      open: (project: string) => invokeOrUnavailable("render_cache_open", { project }),
      // Normalize the binary arg to a Uint8Array over exactly the caller's
      // bytes (Electron's preload wraps data the same way).
      put: (project: string, key: string, data: ArrayBuffer) =>
        invokeOrUnavailable("render_cache_put", {
          project,
          key,
          data: toBytes(data),
        }),
      // Rust render_cache_get returns a raw Response (ArrayBuffer on a hit,
      // JSON null on a miss); the preload contract is Uint8Array | undefined
      // and DesktopDiskChunkStore.get reads data.buffer/data.byteOffset, so
      // map null -> undefined and any binary shape -> Uint8Array.
      get: async (project: string, key: string) => {
        const data: any = await invokeOrUnavailable("render_cache_get", { project, key });
        return data == null ? undefined : toBytes(data);
      },
      delete: (project: string, keys: string[]) => invokeOrUnavailable("render_cache_delete", { project, keys }),
      list: (project: string) => invokeOrUnavailable("render_cache_list", { project }),
      // rendercache_clear returns freed bytes; the renderer contract is
      // boolean, and 0 freed (already empty) is still a successful clear.
      clearProject: async (project: string) => {
        await inv("rendercache_clear", { scope: "project", projectId: project });
        return true;
      },
      clearAll: async () => {
        await inv("rendercache_clear", { scope: "all" });
        return true;
      },
      // Rust rendercache_stats returns { totalBytes, fileCount }, but the
      // preload/panel contract is { bytes, projects: [{ key, bytes, files,
      // touchedAt }] } and RenderCachePanel reads (await usage()).bytes.
      // No Rust command exposes the per-project breakdown yet (the usage
      // collector in render_cache.rs is internal only), so projects is []
      // until one lands; bytes is the exact total.
      usage: async () => {
        const stats: any = await inv("rendercache_stats");
        return {
          bytes: typeof stats?.bytes === "number" ? stats.bytes : typeof stats?.totalBytes === "number" ? stats.totalBytes : 0,
          projects: Array.isArray(stats?.projects) ? stats.projects : [],
        };
      },
      stat: (paths: string[]) => invokeOrUnavailable("render_cache_stat", { paths }),
    },

    watchFolders: (() => {
      // Rust (commands/media.rs, registered in lib.rs): watch_list ->
      // WatchConfig { enabled, folders: [{ id, path, kind, enabled, paused,
      // bin, presetId, outputDir, createProxies, includeProjects,
      // processExisting }] } (T166: those Electron config fields are now
      // persisted on WatchFolder; `paused` is Rust's derived serialised
      // alias `!enabled`) / watch_add { folder, kind } -> folder /
      // watch_remove { id } / watch_update { id, patch } -> folder /
      // watch_pick_output { id } -> { changed, path? } / watch_retry
      // { itemId } / watch_clear_finished (lib.rs registers both the
      // short names used here and the watch_folders_* aliases).
      // watch_set_enabled { enabled } stays the GLOBAL switch: the
      // panel/preload contract has no global toggle and its per-folder
      // `paused` patch must NOT be mapped onto it -- that would pause
      // every folder; `paused` goes through watch_update, where Rust
      // maps it onto the folder's own `enabled`.
      // Push event: "watch://changed" batches { folderId, kind,
      // state: "waiting"|"ready", files: [{ path, name, size, modifiedMs,
      // extension, change }] }.
      //
      // The panel (WatchFoldersPanel.tsx / global.d.ts) instead consumes
      // a snapshot { folders: [{ config, status }], items } on both
      // list() and onChange(cb) -- Electron main broadcasts that whole
      // snapshot after every mutation and poll. So list()/onChange here
      // map WatchConfig onto the snapshot shape directly from the Rust
      // fields, keeping Electron manager.ts defaults only where Rust
      // stores null/empty (presetId "1080p-high" when null, export
      // outputDir "<path>/output" when empty, bin "Watch folder" for
      // ingest / "" for export when null, baselined true -- watch_add
      // baselines before returning), and synthesize items/status counts
      // from the watch://changed batches seen since install (T104; Rust
      // emits files only; "ready" export batches park as "queued" items).
      //
      // update()/pickOutput()/retry()/clearFinished() are real Rust
      // invokes (T346; no shim-memory overrides): Rust validates and
      // persists (preset ids, unknown/non-export folder errors, the
      // pickOutput dialog + outputDir, retry of failed ledger entries
      // re-emitted as watch://changed, clearFinished ledger prune).
      // Each successful call re-broadcasts a refetched snapshot because
      // the panel relies on onChange to refresh after mutations Rust
      // does not announce via watch://changed; a failed invoke
      // propagates (no broadcast) so the panel surfaces Rust's message.
      // Renderer add(kind) opens the folder dialog in main under
      // Electron; here the bridge picks the folder (fs_open_dialog
      // directories mode, global dialog as fallback) for watch_add.
      const itemsById = new Map<string, any>();
      const subscribers = new Set<(snapshot: any) => void>();
      let offChanged: Unlisten | undefined;
      const FINISHED_STATES = new Set(["done", "failed", "duplicate", "cancelled"]);

      const toConfig = (folder: any) => {
        const kind = folder?.kind === "export" || folder?.kind === "render" ? "export" : "ingest";
        const folderPath = typeof folder?.path === "string" ? folder.path : "";
        const sep = folderPath.includes("\\") ? "\\" : "/";
        return {
          id: folder?.id,
          kind,
          path: folder?.path,
          // Rust serialises the derived `paused = !enabled` alias;
          // fall back to `enabled` for payloads that predate it.
          paused: typeof folder?.paused === "boolean" ? folder.paused : folder?.enabled === false,
          bin: typeof folder?.bin === "string" ? folder.bin : kind === "ingest" ? "Watch folder" : "",
          createProxies: folder?.createProxies === true,
          presetId: typeof folder?.presetId === "string" && folder.presetId ? folder.presetId : "1080p-high",
          outputDir:
            typeof folder?.outputDir === "string" && folder.outputDir
              ? folder.outputDir
              : kind === "export"
                ? `${folderPath.replace(/[\\/]+$/, "")}${sep}output`
                : "",
          includeProjects: folder?.includeProjects === true,
          baselined: true,
          processExisting: folder?.processExisting === true,
        };
      };

      const snapshotFrom = (watchConfig: any) => {
        const folders: any[] = Array.isArray(watchConfig?.folders) ? watchConfig.folders : [];
        const knownIds = new Set(folders.map((folder) => folder?.id));
        const items = [...itemsById.values()].filter((item) => knownIds.has(item.folderId)).reverse();
        const countFor = (folderId: string, ...states: string[]) =>
          items.filter((item) => item.folderId === folderId && states.includes(item.state)).length;
        return {
          folders: folders.map((folder) => {
            const config = toConfig(folder);
            return {
              config,
              status: {
                state: config.paused ? "paused" : "watching",
                detecting: countFor(config.id, "detecting"),
                queued: countFor(config.id, "queued", "waiting"),
                running: countFor(config.id, "running"),
                done: countFor(config.id, "done"),
                failed: countFor(config.id, "failed"),
                duplicates: countFor(config.id, "duplicate"),
              },
            };
          }),
          items,
        };
      };

      const fetchSnapshot = async () => snapshotFrom(await inv("watch_list"));

      // Best-effort snapshot push to onChange subscribers (Electron
      // broadcasts after every mutation/poll; the panel refreshes only
      // via onChange for update/pickOutput/remove/retry/clearFinished).
      const broadcast = async () => {
        let snapshot: any;
        try {
          snapshot = await fetchSnapshot();
        } catch {
          return;
        }
        for (const cb of [...subscribers]) {
          try {
            cb(snapshot);
          } catch {
            // A throwing subscriber must not break the bridge.
          }
        }
      };

      const pickFolder = async (title: string): Promise<string | undefined> => {
        try {
          const picked: any = await inv("fs_open_dialog", { title, directories: true, multiple: false });
          if (picked?.canceled) return undefined;
          if (typeof picked === "string") return picked;
          return Array.isArray(picked?.paths) && typeof picked.paths[0] === "string" ? picked.paths[0] : undefined;
        } catch (error) {
          if (typeof tauri?.dialog?.open === "function") {
            return firstPath(await tauri.dialog.open({ title, directory: true, multiple: false })) ?? undefined;
          }
          throw error;
        }
      };

      return {
        list: () => fetchSnapshot(),
        add: async (kind: "ingest" | "export") => {
          const folder = await pickFolder(
            kind === "ingest" ? "Choose a folder to import media from" : "Choose a folder to render files from",
          );
          if (!folder) return { added: false };
          const addedFolder: any = await inv("watch_add", { folder, kind });
          await broadcast();
          return { added: true, ...(addedFolder?.id ? { id: addedFolder.id } : {}) };
        },
        update: async (id: string, patch: any) => {
          // Rust validates the patch (unknown fields, preset ids) and
          // the folder id, maps `paused` onto `enabled`, and persists;
          // its errors propagate to the panel verbatim.
          await inv("watch_update", { id, patch });
          await broadcast();
        },
        pickOutput: async (id: string) => {
          // Rust validates the export folder, opens the dialog itself,
          // and persists outputDir; map its { changed, path? } result
          // onto the panel/preload { changed } shape.
          const picked: any = await inv("watch_pick_output", { id });
          const changed = picked?.changed === true;
          if (changed) await broadcast();
          return { changed };
        },
        remove: async (id: string) => {
          await inv("watch_remove", { id });
          for (const [itemId, item] of [...itemsById.entries()]) {
            if (item.folderId === id) itemsById.delete(itemId);
          }
          await broadcast();
        },
        retry: async (itemId: string) => {
          // Rust resolves the selector against its ledger ("<folderId>:<path>",
          // folder id, or path), resets failed entries to seen, and
          // re-emits them as watch://changed -- synthesized back into
          // itemsById by onChange below. Unknown/non-failed targets are
          // a silent Rust-side no-op (retried: 0), like Electron.
          await inv("watch_retry", { itemId });
          await broadcast();
        },
        clearFinished: async () => {
          await inv("watch_clear_finished");
          // Mirror Rust's ledger prune on the synthesized item cache so
          // finished items leave the panel snapshot too.
          for (const [itemId, item] of [...itemsById.entries()]) {
            if (FINISHED_STATES.has(item.state)) itemsById.delete(itemId);
          }
          await broadcast();
        },
        onChange: (cb: any) => {
          subscribers.add(cb);
          if (!offChanged) {
            offChanged = sub("watch://changed", async (batch: any) => {
              const folderId = typeof batch?.folderId === "string" ? batch.folderId : undefined;
              // Paused folders are no longer a bridge concern: Rust's
              // poller honours per-folder `enabled` and emits no batches
              // for them (previously suppressible only via shim overrides).
              if (folderId && Array.isArray(batch?.files)) {
                const state = batch.state === "waiting" ? "waiting" : "queued";
                for (const file of batch.files) {
                  if (!file || typeof file.path !== "string") continue;
                  const itemId = `${folderId}:${file.path}`;
                  itemsById.set(itemId, {
                    id: itemId,
                    folderId,
                    name:
                      typeof file.name === "string" && file.name
                        ? file.name
                        : file.path.split(/[\\/]/).pop() ?? file.path,
                    path: file.path,
                    state,
                    progress: null,
                    createdAt: itemsById.get(itemId)?.createdAt ?? Date.now(),
                  });
                }
              }
              await broadcast();
            });
          }
          return () => {
            subscribers.delete(cb);
            if (subscribers.size === 0) {
              offChanged?.();
              offChanged = undefined;
            }
          };
        },
      };
    })(),

    mcp: {
      // NOTE: under Tauri, DesktopApp installs desktop/tauri-mcp-handler.ts
      // (real mcp://tool-call transport) INSTEAD of this onRequest, so this
      // legacy Electron-channel subscription stays inert there by design.
      // The reply shape is still reconciled to the Rust contract
      // (mcp.rs): mcp_respond { id, result } where result is the handler's
      // { ok, result?, error? } envelope (normalize_tool_result unwraps it).
      onRequest: (handler: any) => {
        const off = sub("openreel:mcp:request", async (req: any) => {
          const callId = req?.callId ?? req?.id;
          try {
            const res: any = await handler(req);
            await inv("mcp_respond", {
              id: callId,
              result: {
                ok: res?.ok ?? true,
                ...(res?.result !== undefined ? { result: res.result } : {}),
                ...(res?.summary !== undefined ? { summary: res.summary } : {}),
                ...(res?.error ? { error: res.error } : {}),
              },
            });
          } catch (error) {
            await inv("mcp_respond", {
              id: callId,
              result: {
                ok: false,
                error: error instanceof Error ? error.message : String(error),
              },
            }).catch(() => undefined);
          }
        });
        // No mcp_ready command exists (mcp.rs has no renderer-ready queue);
        // kept fire-and-forget for a future shell build.
        void invokeOrUnavailable("mcp_ready").catch(() => undefined);
        return off;
      },
      getStatus: () => inv("mcp_get_status"),
      rotateToken: () => inv("mcp_rotate_token"),
      // Rust (commands/mcp_files.rs, T89, registered in lib.rs):
      // mcp_test_connection / mcp_get_client_status / mcp_get_policy take
      // no args; mcp_set_policy { allowedRoots } (Tauri binds its
      // allowed_roots param from that flat key -- McpPanel's
      // set({ allowedRoots }) call passes through unchanged). Plain inv
      // now that the commands exist, so McpPanel's unavailable-probe
      // resolves instead of rejecting into its hide path.
      testConnection: () => inv("mcp_test_connection"),
      getClientStatus: () => inv("mcp_get_client_status"),
      getPolicy: () => inv("mcp_get_policy"),
      setPolicy: (policy: any) => inv("mcp_set_policy", policy),
      // resolveFiles / placeOutput / getAppInfo stay on
      // invokeOrUnavailable, unchanged by this flip.
      resolveFiles: (args: any) => invokeOrUnavailable("mcp_files_resolve_files", args),
      // T257: `move` is a Rust keyword, so the Rust parameter is `move_`.
      // tauri-macros 2.8.1 derives its JS key as `move` (unraw + heck
      // lowerCamelCase drops the trailing `_`), but dual-send `move_` too:
      // Tauri looks each arg up independently and ignores unknown keys,
      // so either spelling binds. `move` (the public arg) wins over an
      // incoming `move_` alias; `undefined` stays absent after JSON.
      placeOutput: (args: any) =>
        invokeOrUnavailable("mcp_files_place_output", {
          ...args,
          move: args?.move ?? args?.move_,
          move_: args?.move ?? args?.move_,
        }),
      getAppInfo: () => invokeOrUnavailable("mcp_app_info"),
    },

    exportSegments: {
      // Rust (commands/export_segments.rs, T42): export_segments_start
      // { jobId?, settings?, start?, segments?, workers?,
      // projectSnapshotRef? } (the flat payload parallel-segment-export.ts
      // passes) / export_segments_init { sessionId } /
      // export_segments_next { sessionId } /
      // export_segments_audio_chunk { sessionId, chunk, position } /
      // export_segments_audio_finish { sessionId } /
      // export_segments_fail { sessionId, message } /
      // export_segments_cancel { sessionId } /
      // export_segments_join { sessionId, outputPath? } (T76, below).
      // Distinct from the segment_spawn/join backend in commands/segments.rs.
      start: (args: any) => inv("export_segments_start", args),
      cancel: (sessionId: string) => inv("export_segments_cancel", { sessionId }),
      init: (sessionId: string) => inv("export_segments_init", { sessionId }),
      next: (sessionId: string) => inv("export_segments_next", { sessionId }),
      // Rust takes Vec<u8>: convert ArrayBuffer -> Uint8Array (as
      // renderCache.put does) so the JSON invoke does not mangle it;
      // toBytes also covers views/number arrays at runtime.
      writeAudioChunk: (sessionId: string, chunk: ArrayBuffer, position: number) =>
        inv("export_segments_audio_chunk", {
          sessionId,
          chunk: toBytes(chunk),
          position,
        }),
      finishAudio: (sessionId: string) => inv("export_segments_audio_finish", { sessionId }),
      fail: (sessionId: string, message: string) =>
        inv("export_segments_fail", { sessionId, message }),
      // Rust shape (commands/export_segments.rs, T76):
      // export_segments_join { sessionId, jobId?, outputPath?, output? } ->
      // { sessionId, jobId, outputPath, output, path, inputCount,
      // hasAudio, code, stderrTail }. The #[tauri::command] exists and
      // lib.rs registers it (all eight exportSegments commands, incl.
      // export_segments_join), so invoke it directly via `inv`.
      // On success Rust emits the session "done" event and settles the
      // session; with a segment plan it refuses until every planned
      // segment was reported complete, and a plan-less session joins
      // whatever the dir scan finds. Electron has no join method (main
      // assembles; parallel-segment-export.ts waits for the "done"
      // event), so accept both (sessionId, outputPath) and a single
      // { sessionId, outputPath } args object (args.jobId /
      // args.output / args.path still normalize onto the Rust params).
      join: (sessionIdOrArgs: any, outputPath?: string) => {
        const args = sessionIdOrArgs && typeof sessionIdOrArgs === "object" ? sessionIdOrArgs : {};
        const sessionId =
          typeof sessionIdOrArgs === "string" ? sessionIdOrArgs : (args.sessionId ?? args.jobId);
        return inv("export_segments_join", {
          sessionId,
          outputPath: outputPath ?? args.outputPath ?? args.output ?? args.path,
        });
      },
      onEvent: (cb: any) => sub("openreel:exportSegments:event", cb),
    },

    linkedComp: {
      // Rust (commands/windows_aux.rs): linkedcomp_open { compId, title? }
      // -> window label (linked-comp-bridge.ts already handles the string
      // return). post() is the Rust hub relay (`linked_comp_post
      // { targetLabel, message }`, Electron LinkedCompHub parity): host
      // messages (state/gone) target that composition's window, comp
      // messages (hello/edit/closed) target "main", and Rust validates the
      // envelope, direction, and injected sender label before emitting to
      // that window only. linked-comp-bridge.ts keeps BroadcastChannel
      // primary and only reaches this post when it is unavailable/throws.
      // Registered in lib.rs's generate_handler! (all `windows_aux`
      // commands incl. `linked_comp_post`); invokeOrUnavailable is
      // transparent on success.
      open: (compositionId: string) => inv("linkedcomp_open", { compId: compositionId }),
      post: (message: any) => {
        const compositionId = typeof message?.compositionId === "string" ? message.compositionId : "";
        const targetLabel =
          message?.type === "state" || message?.type === "gone" ? `linkedcomp-${compositionId}` : "main";
        // Fire-and-forget by contract (post(): void), so never throw; but
        // warn rather than swallow silently — on this fallback path a
        // rejection (validation/routing/window-not-open) loses the message.
        // Log type/target only, never the body (state/edit carry templates).
        void invokeOrUnavailable("linked_comp_post", { targetLabel, message }).catch((error) => {
          console.warn(
            `[linkedComp] linked_comp_post (${String(message?.type ?? "unknown")} -> ${targetLabel}) failed`,
            error,
          );
        });
      },
      // Rust emits the bare Electron-named alias to the target window (plus
      // the canonical linkedcomp://message { message, from } event), so
      // subscribers keep receiving the bare message as before.
      onMessage: (cb: any) => sub("openreel:linkedComp:message", cb),
    },

    lifecycle: {
      // Rust (commands/window.rs): emits "openreel:query-unsaved" /
      // "openreel:flush-before-close" (no payload), expects
      // lifecycle_reply { dirty } / lifecycle_flush_reply { ok } back.
      // Subscribing never throws, so registration is boot-safe in any
      // shell build.
      onQueryUnsaved: (handler: any) =>
        sub("openreel:query-unsaved", () => {
          let dirty = false;
          try {
            dirty = handler() === true;
          } catch {
            dirty = true;
          }
          void inv("lifecycle_reply", { dirty }).catch(() => undefined);
        }),
      onFlush: (handler: any) =>
        sub("openreel:flush-before-close", async () => {
          let ok = true;
          try {
            await handler();
          } catch {
            ok = false;
          }
          void inv("lifecycle_flush_reply", { ok }).catch(() => undefined);
        }),
    },
  };

  // Populate the pathForFile registry from live drag-drop events. Guarded
  // so a shell without drag-drop support still installs the bridge.
  try {
    registerDragDropRegistry();
  } catch {
    // pathForFile then resolves every File to "" as before.
  }

  try {
    w.openreel = bridge;
  } catch {
    return false;
  }

  // Load-failure detection (DUI2#5): Tauri 2 has no did-fail-load event,
  // so JS detection is the only channel to Rust's ui_show_load_error
  // (commands/window.rs). Deliberately NOT every window error /
  // unhandledrejection: those already have crash reporting
  // (desktop/crash-reporting.ts, local-only) and are usually recoverable,
  // so a modal Reload/Quit on any of them would hijack a working app.
  // Only genuine load failures are reported, once per page (the latch
  // resets on reload, when the bridge reinstalls):
  // - a `window.__openreelBootError` flag (string detail or `true`) set
  //   before this bridge ran, e.g. by an inline boot script; and
  // - failed <script> resource loads, which surface as capture-phase
  //   error events targeted at the element (they do not bubble).
  let loadErrorShown = false;
  const showLoadError = (message: string): void => {
    if (loadErrorShown) return;
    loadErrorShown = true;
    void inv("ui_show_load_error", { message: message.slice(0, 500) }).catch(() => undefined);
  };
  const bootError = w.__openreelBootError;
  if (typeof bootError === "string" && bootError) {
    showLoadError(`Failed to load the app interface: ${bootError}`);
  } else if (bootError === true) {
    showLoadError("Failed to load the app interface.");
  }
  w.addEventListener(
    "error",
    (event: ErrorEvent) => {
      const target = event.target as { tagName?: unknown; src?: unknown } | null;
      if (target?.tagName !== "SCRIPT") return;
      const src = typeof target.src === "string" && target.src ? target.src : "a script file";
      showLoadError(`Failed to load ${src}.`);
    },
    true,
  );
  return true;
}
