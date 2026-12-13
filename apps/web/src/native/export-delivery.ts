// Native (Capacitor) export delivery: an OPFS-backed writable sink whose
// close() copies the finished file into the app Cache directory via the
// @capacitor/filesystem plugin, mirrors it into the user-visible
// Movies/OpenEditor media-store collection (OpenEditorMediaStore plugin,
// best-effort — the cache copy alone is invisible once the share sheet is
// dismissed), and then opens the share sheet best-effort.
//
// Web-safe by construction: no static Capacitor imports. The plugins are
// loaded with dynamic imports inside close()/share only (mirroring
// media-picker.ts), so plain browser builds never fetch them.
//
// Sink semantics mirror the OPFS sink in services/export-runner.ts: writes,
// seeks and truncates delegate to the real OPFS stream (so positional
// writes and {type:"write"|"seek"|"truncate"} commands behave exactly as
// the native FileSystemWritableFileStream). Once closed or aborted, every
// further operation rejects with "Export destination is closed". When OPFS
// is unavailable, createMemoryExportWritable below provides the same
// semantics from an in-memory buffer instead.

const OPFS_TMP_PREFIX = ".openreel-export-";
const OPFS_TMP_TTL_MS = 60 * 60 * 1000;

// Cap for the in-memory fallback sink (used only when OPFS is unavailable):
// the whole export is held in RAM (plus a Blob copy on close), so an
// unbounded buffer would OOM the WebView. Failing honestly past 256 MB is
// better than a silent crash/OOM kill with no explanation.
const MEMORY_FALLBACK_MAX_BYTES = 256 * 1024 * 1024;

type OpfsWriteHandle = FileSystemFileHandle & {
  createWritable?: (opts?: { keepExistingData?: boolean }) => Promise<FileSystemWritableFileStream>;
};

type OpfsDirHandle = FileSystemDirectoryHandle & {
  keys?: () => AsyncIterableIterator<string>;
};

/** Structural minimum of @capacitor/filesystem used here (data: unknown — see Blob note in writeExportToCapacitorCache). */
type CapacitorFilesystem = {
  writeFile: (options: { path: string; data: unknown; directory?: string }) => Promise<{ uri?: string }>;
};

type FilesystemModule = {
  Filesystem?: CapacitorFilesystem;
  Directory?: { Cache?: string };
  default?: CapacitorFilesystem;
};

type CapacitorShare = {
  // dialogTitle is the Android share-chooser heading (@capacitor/share 8);
  // it labels the sheet only and is not sent to the receiving app.
  share: (options: { title?: string; dialogTitle?: string; files?: string[] }) => Promise<unknown>;
};

type ShareModule = {
  Share?: CapacitorShare;
  default?: CapacitorShare;
};

type OpenEditorMediaStorePlugin = {
  saveToMovies: (options: {
    name: string;
    sourcePath: string;
    mimeType?: string;
  }) => Promise<{ uri?: string; path?: string }>;
};

type CapacitorBridgeForMediaStore = {
  Plugins?: { OpenEditorMediaStore?: OpenEditorMediaStorePlugin };
  registerPlugin?: (name: string) => OpenEditorMediaStorePlugin;
};

async function getOpfsRoot(): Promise<OpfsDirHandle | null> {
  try {
    const storage = navigator.storage as StorageManager & {
      getDirectory?: () => Promise<OpfsDirHandle>;
    };
    if (!storage || typeof storage.getDirectory !== "function") return null;
    return await storage.getDirectory();
  } catch {
    return null;
  }
}

/** Same prefix/TTL as the runner's sweep, so either side cleans up the other's orphans. */
async function sweepStaleOpfsTemps(root: OpfsDirHandle, now: number): Promise<void> {
  if (typeof root.keys !== "function") return;
  try {
    const stale: string[] = [];
    for await (const name of root.keys()) {
      if (!name.startsWith(OPFS_TMP_PREFIX)) continue;
      const stamp = Number(name.slice(OPFS_TMP_PREFIX.length).split("-")[0]);
      if (Number.isFinite(stamp) && now - stamp > OPFS_TMP_TTL_MS) stale.push(name);
    }
    for (const name of stale) {
      await root.removeEntry(name).catch(() => undefined);
    }
  } catch {
    void 0;
  }
}

function safeExportName(filename: string): string {
  const base = filename.split(/[\\/]/).pop() ?? "";
  const cleaned = Array.from(base, (ch) => (ch.charCodeAt(0) < 0x20 ? " " : ch))
    .join("")
    .trim();
  return cleaned.length > 0 ? cleaned : "export";
}

// Bounded conversion chunk: caps the number of arguments spread into
// String.fromCharCode (no stack overflow on large exports) and is a
// multiple of 3, so per-chunk btoa() output concatenates to the
// whole-file encoding (only the final chunk may carry padding).
const BASE64_CHUNK_BYTES = 48 * 1024;

function arrayBufferToBase64Chunked(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  const chunks: string[] = [];
  for (let offset = 0; offset < bytes.length; offset += BASE64_CHUNK_BYTES) {
    const chunk = bytes.subarray(offset, Math.min(offset + BASE64_CHUNK_BYTES, bytes.length));
    chunks.push(btoa(String.fromCharCode(...chunk)));
  }
  return chunks.join("");
}

/**
 * Copy the finished OPFS file into Directory.Cache under `exports/<name>`
 * and return the plugin-reported URI (null if the plugin returns none).
 * The whole file crosses the WebView->native bridge here; see limits note
 * in the file header / delivery report.
 *
 * Tries a Blob write first (see note below); if that throws — e.g. on a
 * WebView/plugin version that rejects Blob data — retries with the file
 * base64-encoded as a string. If both writes fail, rethrows so the
 * caller can preserve the OPFS temp file for its error path / TTL sweep.
 */
async function writeExportToCapacitorCache(file: File, safeName: string): Promise<string | null> {
  const mod = (await import("@capacitor/filesystem")) as unknown as FilesystemModule;
  const Filesystem = mod.Filesystem ?? mod.default;
  if (!Filesystem || typeof Filesystem.writeFile !== "function") {
    throw new Error("Native filesystem plugin is unavailable, so the export could not be saved.");
  }
  const directory = mod.Directory?.Cache ?? "CACHE";
  const path = `exports/${safeName}`;
  // Blob data: @capacitor/filesystem's types historically declare string
  // data only, but Capacitor 8 accepts a Blob at runtime. Routing it
  // through the local structural type (data: unknown) passes the Blob
  // natively instead of base64-encoding the entire export in JS. Some
  // WebViews/plugin versions reject Blob data, so fall back to a
  // base64 string write (chunked conversion) on failure.
  try {
    const result = await Filesystem.writeFile({ path, data: file, directory });
    return result?.uri ?? null;
  } catch (blobError) {
    console.warn("[export-delivery] Blob write to Capacitor cache failed; retrying with base64", blobError);
    try {
      const data = arrayBufferToBase64Chunked(await file.arrayBuffer());
      const result = await Filesystem.writeFile({ path, data, directory });
      return result?.uri ?? null;
    } catch (fallbackError) {
      throw new Error("Failed to save the export to the app cache (both Blob and base64 writes failed).", {
        cause: fallbackError,
      });
    }
  }
}

/**
 * Mirror the just-written cache copy into Movies/OpenEditor via the custom
 * OpenEditorMediaStore plugin, so the export remains user-visible in
 * gallery/file-manager apps after the share sheet is dismissed (and after
 * the OS purges Cache / the OPFS temp is deleted). Reached dynamically
 * through the global Capacitor bridge — Plugins proxy first, registering
 * on the fly when the proxy has not landed yet (same pattern as
 * app-settings.ts). Best-effort: missing plugin/bridge or any rejection
 * is swallowed and logged; the cache copy and the returned URI are
 * unaffected.
 */
async function saveExportToMoviesBestEffort(safeName: string, mimeType?: string): Promise<void> {
  try {
    if (typeof window === "undefined") return;
    const bridge = (window as unknown as { Capacitor?: CapacitorBridgeForMediaStore }).Capacitor;
    let plugin = bridge?.Plugins?.OpenEditorMediaStore;
    if (!plugin && typeof bridge?.registerPlugin === "function") {
      plugin = bridge.registerPlugin("OpenEditorMediaStore");
    }
    if (!plugin || typeof plugin.saveToMovies !== "function") return;
    const trimmedMime = mimeType?.trim();
    await plugin.saveToMovies({
      name: safeName,
      sourcePath: `exports/${safeName}`,
      mimeType: trimmedMime ? trimmedMime : undefined,
    });
  } catch (error) {
    console.warn(
      "[export-delivery] Saving export to Movies/OpenEditor failed; export remains in the app cache",
      error,
    );
  }
}

async function shareExportBestEffort(title: string, uri: string, shareHint?: string): Promise<void> {
  try {
    const mod = (await import("@capacitor/share")) as unknown as ShareModule;
    const Share = mod.Share ?? mod.default;
    if (!Share || typeof Share.share !== "function") {
      console.warn("[export-delivery] Share plugin unavailable; export remains in the app cache");
      return;
    }
    // shareHint (e.g. "TikTok") only heads the Android chooser via dialogTitle;
    // never pass it as `text`, which receiving apps would prefill as a caption.
    const hint = shareHint?.trim();
    await Share.share({ title, files: [uri], ...(hint ? { dialogTitle: `Share to ${hint}` } : {}) });
  } catch (error) {
    // Best-effort: the file is already saved in Cache. A dismissed share
    // sheet also lands here and must not fail a completed export.
    console.warn("[export-delivery] Share sheet unavailable; export remains in the app cache", error);
  }
}

/**
 * Deliver an already-encoded Blob to the native cache + share sheet.
 * Used for queued exports (encoded to OPFS by the queue runner, delivered
 * on user tap). Returns the cache URI, or null if the plugin reports none.
 * Throws if the native write fails; the caller's OPFS copy (keyed by job
 * id) is retained by the queue storage, so delivery can be retried.
 * `shareHint` optionally names the intended destination (e.g. "TikTok") for
 * the share-sheet heading; existing callers omit it and behaviour is unchanged.
 */
export async function deliverBlobViaCapacitor(blob: Blob, filename: string, shareHint?: string): Promise<string | null> {
  if (blob.size === 0) throw new Error("Export produced an empty file");
  const safeName = safeExportName(filename);
  const file = blob instanceof File ? blob : new File([blob], safeName, { type: blob.type });
  const uri = await writeExportToCapacitorCache(file, safeName);
  // User-visible Movies/OpenEditor copy before the share sheet, so the
  // export survives a dismissed share (and Cache purge). Best-effort.
  await saveExportToMoviesBestEffort(safeName, file.type);
  if (uri) await shareExportBestEffort(safeName, uri, shareHint);
  return uri;
}

/**
 * In-memory fallback sink, used only when OPFS is unavailable or cannot
 * provide a writable stream on this device. Mirrors the buffered sink in
 * services/export-runner.ts (seek/write/truncate commands, positional
 * writes, closed/aborted rejection), but delivers via Capacitor on close
 * instead of an anchor download. abort() discards the buffer.
 */
function createMemoryExportWritable(filename: string, shareHint?: string): FileSystemWritableFileStream {
  let buffer = new Uint8Array(1024 * 1024);
  let length = 0;
  let cursor = 0;
  let finished = false;
  let aborted = false;
  const checkOpen = () => {
    if (finished) throw new Error("Export destination is closed");
  };
  const validPosition = (value: number) => {
    if (!Number.isSafeInteger(value) || value < 0) throw new Error("Invalid export file position");
  };
  const grow = (needed: number) => {
    // Honest cap (see MEMORY_FALLBACK_MAX_BYTES): past 256 MB buffered we
    // fail with an explanation instead of attempting an unbounded allocation.
    if (needed > MEMORY_FALLBACK_MAX_BYTES) {
      throw new Error(
        "This export exceeds the 256 MB limit for the in-memory fallback because browser storage (OPFS) is unavailable on this device. Try a shorter or lower-quality export.",
      );
    }
    if (needed <= buffer.length) return;
    const next = new Uint8Array(Math.min(MEMORY_FALLBACK_MAX_BYTES, Math.max(needed, buffer.length * 2)));
    next.set(buffer.subarray(0, length));
    buffer = next;
  };
  const sink = {
    async seek(position: number) {
      checkOpen();
      validPosition(position);
      cursor = position;
    },
    async write(data: unknown) {
      checkOpen();
      if (data && typeof data === "object" && "type" in data && !(data instanceof Blob)) {
        const command = data as { type: string; data?: unknown; position?: number; size?: number };
        if (command.type === "seek") return sink.seek(command.position!);
        if (command.type === "truncate") return sink.truncate(command.size!);
        if (command.type !== "write") throw new Error("Unsupported export write command");
        if (command.position !== undefined) await sink.seek(command.position);
        data = command.data;
      }
      const bytes =
        typeof data === "string"
          ? new TextEncoder().encode(data)
          : data instanceof Blob
            ? new Uint8Array(await data.arrayBuffer())
            : data instanceof ArrayBuffer
              ? new Uint8Array(data)
              : ArrayBuffer.isView(data)
                ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength)
                : null;
      if (!bytes) throw new Error("Unsupported export write data");
      // abort() may have landed while awaiting a Blob chunk above.
      checkOpen();
      const end = cursor + bytes.byteLength;
      validPosition(end);
      grow(end);
      buffer.set(bytes, cursor);
      length = Math.max(length, end);
      cursor = end;
    },
    async close() {
      checkOpen();
      finished = true;
      if (!length) throw new Error("Export produced an empty file");
      const blob = new Blob([buffer.slice(0, length)]);
      // Release the growable buffer before delivery; abort() during
      // delivery discards the pending delivery result below (the Blob
      // already handed to the bridge cannot be recalled once written).
      buffer = new Uint8Array(0);
      length = 0;
      cursor = 0;
      await deliverBlobViaCapacitor(blob, filename, shareHint);
      if (aborted) {
        throw new DOMException("Export cancelled", "AbortError");
      }
    },
    async abort() {
      if (aborted) return;
      aborted = true;
      finished = true;
      buffer = new Uint8Array(0);
      length = 0;
      cursor = 0;
    },
    async truncate(size: number) {
      checkOpen();
      validPosition(size);
      grow(size);
      buffer.fill(0, Math.min(length, size), Math.max(length, size));
      length = size;
      cursor = Math.min(cursor, size);
    },
  };
  return sink as unknown as FileSystemWritableFileStream;
}

/**
 * Create a writable sink for native-mobile exports. Bytes stream into an
 * OPFS temp file during encoding (no in-memory cap); on close() the file
 * is copied to Directory.Cache (`exports/<filename>`) and shared
 * best-effort. abort() closes the stream and removes the temp file.
 *
 * If OPFS is unavailable (no getDirectory/getFileHandle/createWritable,
 * or createWritable throws), falls back to an in-memory buffered sink
 * (capped at MEMORY_FALLBACK_MAX_BYTES) whose close() delivers the
 * buffered Blob via deliverBlobViaCapacitor(); abort() discards it.
 *
 * Cancellation surfaces as DOMException AbortError from close() when
 * abort() lands mid-close, matching the runner's contract.
 */
export async function createCapacitorExportWritable(
  filename: string,
  shareHint?: string,
): Promise<FileSystemWritableFileStream> {
  const root = await getOpfsRoot();
  if (!root) {
    console.warn("[export-delivery] OPFS unavailable; using in-memory fallback");
    return createMemoryExportWritable(filename, shareHint);
  }

  const now = Date.now();
  await sweepStaleOpfsTemps(root, now);

  const tmpName = `${OPFS_TMP_PREFIX}${now}-${Math.random().toString(36).slice(2)}.tmp`;
  const removeTemp = async () => {
    try {
      await root.removeEntry(tmpName);
    } catch {
      void 0;
    }
  };
  const safeName = safeExportName(filename);

  let fileHandle: OpfsWriteHandle;
  try {
    fileHandle = (await root.getFileHandle(tmpName, { create: true })) as OpfsWriteHandle;
  } catch (error) {
    await removeTemp();
    console.warn("[export-delivery] OPFS temp file unavailable; using in-memory fallback", error);
    return createMemoryExportWritable(filename, shareHint);
  }
  if (typeof fileHandle.createWritable !== "function") {
    await removeTemp();
    console.warn("[export-delivery] OPFS streaming writes unavailable; using in-memory fallback");
    return createMemoryExportWritable(filename, shareHint);
  }

  let writable: FileSystemWritableFileStream;
  try {
    writable = await fileHandle.createWritable({ keepExistingData: false });
  } catch (error) {
    await removeTemp();
    console.warn("[export-delivery] OPFS createWritable failed; using in-memory fallback", error);
    return createMemoryExportWritable(filename, shareHint);
  }

  let finished = false;
  let aborted = false;
  const checkOpen = () => {
    if (finished) throw new Error("Export destination is closed");
  };

  return {
    async seek(position: number) {
      checkOpen();
      await writable.seek(position);
    },
    async write(data: unknown) {
      checkOpen();
      await writable.write(data as Parameters<typeof writable.write>[0]);
    },
    async truncate(size: number) {
      checkOpen();
      await writable.truncate(size);
    },
    async close() {
      checkOpen();
      finished = true;
      try {
        await writable.close();
      } catch (error) {
        if (aborted) {
          await removeTemp();
          throw new DOMException("Export cancelled", "AbortError");
        }
        throw error;
      }
      if (aborted) {
        await removeTemp();
        throw new DOMException("Export cancelled", "AbortError");
      }
      let file: File;
      try {
        file = await fileHandle.getFile();
      } catch (error) {
        await removeTemp();
        throw error;
      }
      if (file.size === 0) {
        await removeTemp();
        throw new Error("Export produced an empty file");
      }
      // Only remove the OPFS temp after a successful native write (and
      // share, which is best-effort and never throws). If the native
      // write fails entirely, writeExportToCapacitorCache rethrows and
      // the temp is left behind for the runner's error path / TTL sweep.
      let nativeWriteSucceeded = false;
      try {
        const uri = await writeExportToCapacitorCache(file, safeName);
        nativeWriteSucceeded = true;
        if (aborted) {
          // Cancelled while copying: the Cache copy remains (OS may purge
          // Cache), but no share sheet and an AbortError for the runner.
          throw new DOMException("Export cancelled", "AbortError");
        }
        // User-visible Movies/OpenEditor copy before the share sheet, so
        // the export survives a dismissed share (and Cache purge). It keys
        // off the known cache-relative path, so it runs even when the
        // Filesystem plugin returned no URI. Best-effort, never throws.
        await saveExportToMoviesBestEffort(safeName, file.type);
        if (aborted) {
          throw new DOMException("Export cancelled", "AbortError");
        }
        if (uri) {
          await shareExportBestEffort(safeName, uri, shareHint);
        } else {
          console.warn("[export-delivery] Filesystem plugin returned no URI; share sheet skipped");
        }
        if (aborted) {
          throw new DOMException("Export cancelled", "AbortError");
        }
      } finally {
        if (nativeWriteSucceeded) {
          await removeTemp();
        }
      }
    },
    async abort() {
      if (aborted) return;
      aborted = true;
      finished = true;
      try {
        await writable.abort();
      } catch {
        void 0;
      }
      await removeTemp();
    },
  } as unknown as FileSystemWritableFileStream;
}
