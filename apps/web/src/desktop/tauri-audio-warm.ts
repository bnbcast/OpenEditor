/**
 * Tauri counterpart of Electron's audio warm-up frame — the closest
 * frontend-only equivalent; it is not a process-for-process replica.
 *
 * Electron (apps/desktop): the preload embeds the `openreel-warm://audio/warm.html`
 * page (served by main/protocol.ts) in a hidden, sandboxed iframe at
 * DOMContentLoaded, editor windows only. The cross-scheme frame runs in its
 * own renderer process and merely constructs an `AudioContext`, paying the
 * audio service's first-use device discovery (50-160 ms) there; together with
 * `AudioServiceLaunchOnStartup` (main/gpu/switches.ts) the editor's own first
 * `new AudioContext()` then takes ~25 ms. Nothing plays, so no user gesture
 * is needed.
 *
 * Tauri has no preload/protocol seam to reproduce that isolation from the
 * renderer, so this warms the same webview's media pipeline instead: a hidden
 * `<audio>` element playing a short silent WAV at low volume pays the
 * first-use decode/output cost in-process, before editor playback needs it.
 * Because `play()` with sound is autoplay-blocked without transient user
 * activation (unlike Electron's suspended-context construction), the attempt
 * is deferred to the first pointer/key gesture — typically the welcome-screen
 * click that opens the editor. A rejected play stays armed for the next
 * gesture. The element removes itself shortly after playback ends (hard cap
 * 10 s, mirroring the Electron frame's removal timings).
 *
 * No-op unless the Tauri bridge stamped `window.openreel.__tauri`
 * (installTauriBridge in ./tauri-bridge); Electron (whose preload frame above
 * still runs) and web/mobile return immediately and never touch the DOM.
 */

/** Playback volume for the silent WAV: inaudible content, kept non-zero per the low-volume warm. */
const WARM_VOLUME = 0.01;
/** Hard cap on element lifetime after a successful play, mirroring the Electron frame's 10 s stop. */
const REMOVE_AFTER_MS = 10_000;
const GESTURE_EVENTS = ["pointerdown", "keydown"] as const;

/** True only in the Tauri shell; same cast as `./tauri-mcp-handler` / `./shell/WindowControls`. */
function isTauriShell(): boolean {
  if (typeof window === "undefined") return false;
  const openreel = window.openreel as
    | (typeof window.openreel & { __tauri?: boolean })
    | undefined;
  return Boolean(openreel?.__tauri);
}

let cachedSilentWavDataUri: string | undefined;

/**
 * A 250 ms, 8 kHz, 16-bit mono WAV of digital silence as a data URI, built
 * lazily (and cached) so importing this module costs nothing on the Electron
 * and web paths, where the warm never runs.
 */
export function silentWavDataUri(): string {
  cachedSilentWavDataUri ??= buildSilentWavDataUri();
  return cachedSilentWavDataUri;
}

function buildSilentWavDataUri(): string {
  const sampleRate = 8_000;
  const sampleCount = Math.floor(sampleRate * 0.25);
  const bytesPerSample = 2; // 16-bit mono; silent samples are zero bytes.
  const dataBytes = sampleCount * bytesPerSample;
  const view = new DataView(new ArrayBuffer(44 + dataBytes));
  const writeAscii = (offset: number, text: string) => {
    for (let i = 0; i < text.length; i += 1) view.setUint8(offset + i, text.charCodeAt(i));
  };
  writeAscii(0, "RIFF");
  view.setUint32(4, 36 + dataBytes, true);
  writeAscii(8, "WAVE");
  writeAscii(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true); // PCM
  view.setUint16(22, 1, true); // mono
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * bytesPerSample, true);
  view.setUint16(32, bytesPerSample, true);
  view.setUint16(34, 16, true);
  writeAscii(36, "data");
  view.setUint32(40, dataBytes, true);
  const bytes = new Uint8Array(view.buffer);
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return `data:audio/wav;base64,${btoa(binary)}`;
}

let installed = false;

/**
 * Arms the one-shot silent-audio warm on the first user gesture and returns
 * an unsubscribe that disarms it and removes the element. Installing twice
 * is a no-op (the second cleanup does nothing); after uninstall it can be
 * installed again (React StrictMode remount).
 */
export function installTauriAudioWarm(): () => void {
  if (installed || typeof window === "undefined" || typeof document === "undefined") {
    return () => undefined;
  }
  if (!isTauriShell()) return () => undefined;
  installed = true;

  let element: HTMLAudioElement | null = null;
  let warmed = false;
  let attempting = false;
  let disposed = false;
  const timers = new Set<ReturnType<typeof setTimeout>>();
  const later = (fn: () => void, ms: number) => {
    const timer = setTimeout(() => {
      timers.delete(timer);
      fn();
    }, ms);
    timers.add(timer);
  };
  const removeElement = () => {
    element?.remove();
    element = null;
  };
  const disarm = () => {
    for (const type of GESTURE_EVENTS) {
      window.removeEventListener(type, onGesture, { capture: true });
    }
  };

  function ensureElement(): HTMLAudioElement {
    if (element) return element;
    const audio = document.createElement("audio");
    audio.src = silentWavDataUri();
    audio.preload = "auto";
    audio.setAttribute("aria-hidden", "true");
    audio.tabIndex = -1;
    audio.volume = WARM_VOLUME;
    audio.style.cssText =
      "position:fixed;width:0;height:0;border:0;visibility:hidden;pointer-events:none";
    audio.addEventListener("ended", () => later(removeElement, 1500), { once: true });
    document.body?.appendChild(audio);
    element = audio;
    return audio;
  }

  function onGesture(): void {
    // `attempting` is set synchronously so gestures arriving while the play
    // promise is pending cannot start a second playback.
    if (warmed || attempting || disposed) return;
    attempting = true;
    try {
      void ensureElement()
        .play()
        .then(() => {
          if (disposed || warmed) return;
          warmed = true;
          disarm();
          later(removeElement, REMOVE_AFTER_MS);
        })
        .catch(() => {
          // Autoplay still refused: stay armed and retry on the next gesture.
          attempting = false;
        });
    } catch {
      // Synchronous play() failure: stay armed, as above.
      attempting = false;
    }
  }

  for (const type of GESTURE_EVENTS) {
    window.addEventListener(type, onGesture, { capture: true });
  }

  return () => {
    if (disposed) return;
    disposed = true;
    installed = false;
    disarm();
    for (const timer of timers) clearTimeout(timer);
    timers.clear();
    removeElement();
  };
}
