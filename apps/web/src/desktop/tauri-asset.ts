/**
 * Tauri `asset:` URL helper for local media files (T39).
 *
 * Electron never serves media by URL: the renderer loads everything from
 * memory -- `URL.createObjectURL(item.blob)` (e.g. Preview.tsx) and whole-file
 * bytes over IPC (`window.openreel.fs.readFileBytes`, `ingest.readProxy`).
 * There is no `file://`/`asset:`/`convertFileSrc` usage in apps/web today.
 *
 * Under Tauri, `convertFileSrc(path)` produces an `asset://localhost/...`
 * URL that the shell's asset protocol serves from disk (scope-checked;
 * see apps/desktop-tauri/src-tauri/src/commands/assets.rs). That is the
 * only way a webview `<video>`/`<img>`/`fetch` can reference a disk path --
 * a bare OS path is not a loadable URL.
 *
 * INTEGRATOR WIRING (not done here -- those files are owned elsewhere):
 * grants are process-lifetime and must happen BEFORE first URL use, or the
 * asset request 403s. Exact call sites, in priority order:
 *
 * 1. `services/native-path-hydration.ts` -- `hydrateNativePaths()` (the
 *    `rememberNativePath(item.blob, path)` loop, ~line 32): the reopened-
 *    project path. For each item, also grant `nativePathOf(item)` via
 *    `grantAssetAccessForPath()` below (per-FILE grant, `asset_allow_file`).
 *    This is where grants lost across restarts are rebuilt. `verify()` /
 *    `findMovedNativeSources()` in the same file stay stat-only, no URL.
 * 2. `services/desktop-ingest.ts` -- `loadDesktopProxy()` (~line 490, the
 *    `api.readProxy(playPath)` bytes read; `playPath` is `previewPath ??
 *    ref.path`): grant `playPath` (file) before `fetch(tauriAssetUrlForPath(playPath))`.
 *    Keep the existing Blob contract (`getMediaEngine().extractMetadata(blob)`
 *    + `previewProxyCache.hydrate(live, blob, ...)`) by fetching to a Blob
 *    initially; `ingest.readProxy` stays the fallback. Same file,
 *    `fileFromPath()` (~line 588, `fs.readFileBytes` relink read, 1.5 GiB
 *    cap): grant the relinked `path` before fetching it the same way --
 *    the importer still needs a `File`, so this removes the IPC copy,
 *    not the in-memory blob; keep the cap check (`api.stat` first, as today).
 * 3. `services/desktop-ingest.ts` -- `refreshFolders()` / `onProjectOpened()`:
 *    once `folders.proxyDir`/`mediaDir` resolve, grant each DIRECTORY once
 *    (`asset_allow_directory`) so every proxy/media file inside loads
 *    without per-file grants. The project file itself (`project-manager.ts`
 *    `NativeFileRef { kind: "native", path }`) is read via fs commands and
 *    needs no asset grant.
 * 4. Direct-src consumers (later, biggest win -- no Blob buffering):
 *    `Preview.tsx` fallback `src = URL.createObjectURL(mediaItem.blob)`,
 *    `services/media-browser.ts` `webThumbnail()`/`bridgeBlob()` -- replace
 *    with `tauriAssetUrlForPath(path)` ONLY for path-backed media (picked
 *    files, proxies) after granting; Blob/WebCodecs sources are unchanged.
 *
 * Prerequisites (integrator/T25, see assets.rs header): `tauri.conf.json`
 * `app.security.assetProtocol.enable: true` + scope, `app.withGlobalTauri: true`
 * (this helper needs `window.__TAURI__.core.convertFileSrc`), register
 * `asset_allow_file`/`asset_allow_directory` in the single `generate_handler!`.
 *
 * Security: this helper performs NO grant and NO path validation -- it only
 * converts a path the caller already trusts (picker result, project record).
 * Passing renderer-invented paths here widens the readable set to whatever
 * the conf scope allows; keep callers to picker/project-derived paths.
 */

/** Minimal shapes of the Tauri 2 global (`window.__TAURI__`, needs `withGlobalTauri`). */
interface TauriGlobalShape {
  core?: {
    convertFileSrc?: unknown;
    invoke?: unknown;
  };
}

interface TauriInternalsShape {
  convertFileSrc?: unknown;
  invoke?: unknown;
}

type ConvertFileSrc = (path: string) => string;
type TauriInvoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;

function tauriGlobal(): TauriGlobalShape | undefined {
  if (typeof window === "undefined") return undefined;
  return (window as unknown as { __TAURI__?: TauriGlobalShape }).__TAURI__;
}

function tauriInternals(): TauriInternalsShape | undefined {
  if (typeof window === "undefined") return undefined;
  return (window as unknown as { __TAURI_INTERNALS__?: TauriInternalsShape }).__TAURI_INTERNALS__;
}

/** True when running in a Tauri webview exposing `convertFileSrc` (global or internals). */
export function hasTauriAssetProtocol(): boolean {
  return typeof tauriGlobal()?.core?.convertFileSrc === "function" || typeof tauriInternals()?.convertFileSrc === "function";
}

/**
 * Disk path -> loadable URL.
 *
 * Tauri: `window.__TAURI__.core.convertFileSrc(path)` ->
 * `asset://localhost/<encoded path>` (the shell serves it if the path is in
 * asset-protocol scope; grant first via `grantAssetAccessForPath`).
 * Everywhere else (web, Electron, SSR/tests): returns `path` unchanged.
 * That is a sentinel, NOT a loadable URL -- non-Tauri callers must keep
 * using Blob URLs (`URL.createObjectURL(blob)`) as they do today; gate on
 * `hasTauriAssetProtocol()` before using the result as a `src`.
 * Never throws: a throwing converter (odd path encodings) returns `path`.
 */
export function tauriAssetUrlForPath(path: string): string {
  if (!path) return path;
  try {
    const convert = tauriGlobal()?.core?.convertFileSrc;
    if (typeof convert === "function") {
      return (convert as ConvertFileSrc)(path);
    }
    const internalsConvert = tauriInternals()?.convertFileSrc;
    if (typeof internalsConvert === "function") {
      return (internalsConvert as ConvertFileSrc)(path);
    }
  } catch {
    // Fall through to the unchanged path below.
  }
  return path;
}

/**
 * Grant one file to the asset protocol (`asset_allow_file` in assets.rs) so
 * `tauriAssetUrlForPath(path)` actually loads. Fire-and-forget friendly for
 * hydration loops: resolves `true` when granted, `false` when not in Tauri,
 * the command is unavailable, or the path does not exist -- callers keep
 * their existing bytes/Blob fallback on `false`. Never throws.
 */
export async function grantAssetAccessForPath(path: string): Promise<boolean> {
  if (!path) return false;
  try {
    const coreInvoke = tauriGlobal()?.core?.invoke;
    const invoke = (typeof coreInvoke === "function" ? coreInvoke : tauriInternals()?.invoke) as TauriInvoke | undefined;
    if (typeof invoke !== "function") return false;
    await invoke("asset_allow_file", { path });
    return true;
  } catch {
    return false;
  }
}

/**
 * Grant one directory (recursively) to the asset protocol
 * (`asset_allow_directory` in assets.rs) so `tauriAssetUrlForPath()` loads
 * for files inside it without per-file grants. Same contract as
 * `grantAssetAccessForPath`: resolves `true` when granted, `false` when not
 * in Tauri, the command is unavailable, or the path is not an existing
 * directory -- callers keep their existing bytes/Blob fallback on `false`.
 * Never throws.
 */
export async function grantAssetAccessForDirectory(path: string): Promise<boolean> {
  if (!path) return false;
  try {
    const coreInvoke = tauriGlobal()?.core?.invoke;
    const invoke = (typeof coreInvoke === "function" ? coreInvoke : tauriInternals()?.invoke) as TauriInvoke | undefined;
    if (typeof invoke !== "function") return false;
    await invoke("asset_allow_directory", { path });
    return true;
  } catch {
    return false;
  }
}
