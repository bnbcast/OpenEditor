import { RAW_FILE_ACCEPT } from "@openreel/core/raw/formats";

// Media picking for native (Capacitor) shells and web.
//
// One path everywhere: a plain <input type="file">. In the Android WebView
// the OS file chooser handles it (mixed video/image/audio in a single
// picker). The Capacitor Camera plugin was deliberately NOT used: its
// published Capacitor 8 API has pickImages/pickLimitedLibraryPhotos but no
// pickVideos, so a Camera-first flow could not select videos and needed two
// sequential OS pickers (with cancel-reopen bugs). The file input covers
// every media type in one dialog. Cancelling always resolves to [] and
// never rejects.

/**
 * `accept` for media pickers. Mirrors the AssetsPanel accept list: the
 * extension tokens (.mxf, subtitle/project formats, camera RAW) are needed
 * on Android SAF, where files may be reported as application/octet-stream
 * or application/mxf and would otherwise be greyed out.
 */
export const MEDIA_FILE_ACCEPT = `video/*,audio/*,image/*,.mxf,.prproj,.srt,.vtt,.sbv,.ttml,.dfxp,.itt,.scc,.mcc,.stl,${RAW_FILE_ACCEPT}`;

function pickViaFileInput(): Promise<File[]> {
  return new Promise(resolve => {
    if (typeof document === "undefined" || typeof window === "undefined") {
      resolve([]);
      return;
    }
    const input = document.createElement("input");
    input.type = "file";
    input.accept = MEDIA_FILE_ACCEPT;
    input.multiple = true;
    input.style.position = "fixed";
    input.style.width = "1px";
    input.style.height = "1px";
    input.style.opacity = "0";

    let settled = false;
    let sawBlur = false;
    let focusTimer: number | undefined;
    const finish = (files: File[]) => {
      if (settled) return;
      settled = true;
      window.clearTimeout(focusTimer);
      window.removeEventListener("focus", onFocus, true);
      window.removeEventListener("blur", onBlur, true);
      input.remove();
      resolve(files);
    };
    const onBlur = () => {
      sawBlur = true;
    };
    const onFocus = () => {
      // Some WebViews never fire `cancel` on the input; if focus returns
      // after having been lost (picker dismissed) without a change event,
      // treat the picker as cancelled. Require a prior blur so a premature
      // focus while the picker is still open cannot lose a selection.
      if (!sawBlur) return;
      window.clearTimeout(focusTimer);
      focusTimer = window.setTimeout(() => {
        const files = Array.from(input.files ?? []);
        finish(files);
      }, 800);
    };
    input.addEventListener("change", () => finish(Array.from(input.files ?? [])));
    (input as unknown as EventTarget).addEventListener("cancel", () => finish([]));
    window.addEventListener("focus", onFocus, true);
    window.addEventListener("blur", onBlur, true);

    try {
      document.body.appendChild(input);
      input.click();
    } catch {
      finish([]);
    }
  });
}

/**
 * Pick media files (native shell or web). Resolves to [] on cancel;
 * never rejects.
 */
export async function pickMediaFiles(): Promise<File[]> {
  try {
    return await pickViaFileInput();
  } catch {
    return [];
  }
}
