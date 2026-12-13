import {
  planSidecarFiles,
  subtitlesForRange,
  type CaptionExportSettings,
  type SidecarFile,
  type Subtitle,
} from "@openreel/core";
import { isNativeMobile } from "../native/capacitor-bridge";
import { deliverBlobViaCapacitor } from "../native/export-delivery";

/** Sidecar caption files an export asks for (range-shifted like the video). */
export function sidecarFilesFor(
  subtitles: readonly Subtitle[],
  captions: CaptionExportSettings | undefined,
  options: { baseName: string; frameRate: number; range?: { startTime: number; endTime: number } },
): SidecarFile[] {
  return planSidecarFiles(subtitlesForRange(subtitles, options.range), captions, {
    baseName: options.baseName,
    frameRate: options.frameRate,
  });
}

function browserDownload(file: SidecarFile): void {
  const blob = new Blob([file.bytes.slice().buffer as ArrayBuffer], { type: file.mimeType });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = file.filename;
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

/**
 * Normalize a save-dialog result to a path (or null when cancelled).
 * The Electron/Tauri `fs.showSaveDialog` bridges resolve to `string | null`,
 * but a bridge passing through the native Electron dialog shape resolves to
 * `{ canceled, filePath }` — an object is truthy even when cancelled, so
 * without this it would reach `openWrite` instead of skipping the file.
 * Accept the `path` variant too.
 */
function saveDialogPath(result: unknown): string | null {
  if (!result) return null;
  if (typeof result === "string") return result || null;
  if (typeof result === "object") {
    const r = result as { canceled?: unknown; filePath?: unknown; path?: unknown };
    if (r.canceled) return null;
    if (typeof r.filePath === "string" && r.filePath) return r.filePath;
    if (typeof r.path === "string" && r.path) return r.path;
  }
  return null;
}

/**
 * Save each sidecar file: the desktop app asks where (next to the video), the
 * browser downloads, and native mobile (Capacitor WebView, where anchor
 * downloads are a no-op) delivers via the native cache + share sheet.
 * Returns the filenames written.
 */
export async function saveCaptionSidecars(files: readonly SidecarFile[]): Promise<string[]> {
  const saved: string[] = [];
  const fs = typeof window !== "undefined" ? window.openreel?.fs : undefined;
  for (const file of files) {
    if (fs?.showSaveDialog && fs.openWrite) {
      const ext = file.filename.split(".").pop() ?? "txt";
      const chosen = saveDialogPath(
        await fs.showSaveDialog({
          defaultPath: file.filename,
          filters: [{ name: "Caption file", extensions: [ext] }],
        }),
      );
      if (!chosen) continue;
      const handle = await fs.openWrite(chosen);
      await fs.writeChunk(handle, file.bytes, 0);
      await fs.closeWrite(handle);
    } else if (isNativeMobile()) {
      const blob = new Blob([file.bytes.slice().buffer as ArrayBuffer], { type: file.mimeType });
      await deliverBlobViaCapacitor(blob, file.filename);
    } else browserDownload(file);
    saved.push(file.filename);
  }
  return saved;
}
