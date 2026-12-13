/**
 * Keyboard insets for the native (Capacitor) shell.
 *
 * Native only: the @capacitor/keyboard plugin is loaded through a dynamic
 * import after a native-platform check, so this module has no static
 * imports at all and stays web-safe (the plugin package may be absent
 * from web builds). On web this resolves to a no-op cleanup.
 *
 * While active, `--keyboard-height` on the root element mirrors the
 * on-screen keyboard height (set on `keyboardWillShow`, reset to `0px`
 * on `keyboardWillHide`) so CSS can pad/offset content above the
 * keyboard. The cleanup removes both listeners and the CSS variable.
 * Every failure is swallowed — keyboard insets are best-effort and must
 * never block startup.
 */

/** Minimal structural slice of a Capacitor plugin listener handle. */
interface ListenerHandle {
  remove: () => Promise<unknown>;
}

const KEYBOARD_HEIGHT_VAR = "--keyboard-height";

function setKeyboardHeight(height: number): void {
  try {
    document.documentElement?.style.setProperty(KEYBOARD_HEIGHT_VAR, `${height}px`);
  } catch {
    // No document / style surface in this environment — nothing to set.
  }
}

/**
 * Native check without any static imports: mirrors `capacitor-bridge.ts`
 * (the `window.Capacitor` global), with the bridge module itself consulted
 * dynamically as a fallback signal.
 */
async function isNativeShell(): Promise<boolean> {
  try {
    const capacitor = (globalThis as any).Capacitor;
    const platform = capacitor?.getPlatform?.();
    if (platform === "android" || platform === "ios") return true;
    if (capacitor?.isNativePlatform?.() === true) return true;
  } catch {
    // Bridge present but throwing — fall through to the bridge module.
  }
  try {
    const bridge = (await import("./capacitor-bridge")) as any;
    if (typeof bridge?.isNativeMobile === "function" && bridge.isNativeMobile()) return true;
    const platform = typeof bridge?.getNativePlatform === "function" ? bridge.getNativePlatform() : undefined;
    if (platform === "android" || platform === "ios") return true;
  } catch {
    // Bridge unavailable — treat as web.
  }
  return false;
}

/**
 * Registers keyboard inset listeners (native only) and resolves to a
 * cleanup that removes the listeners and the `--keyboard-height`
 * variable. On web, or if the plugin fails to load, it resolves to a
 * no-op cleanup. Never rejects.
 */
export async function initKeyboardInsets(): Promise<() => void> {
  const noop = (): void => undefined;
  try {
    if (!(await isNativeShell())) return noop;
    if (typeof document === "undefined" || !document.documentElement) return noop;

    let keyboard: any;
    try {
      // @ts-ignore - optional native dependency; may be absent on web builds
      const mod = (await import("@capacitor/keyboard")) as any;
      keyboard = mod?.Keyboard ?? mod?.default ?? mod;
    } catch {
      return noop;
    }
    if (!keyboard || typeof keyboard.addListener !== "function") return noop;

    // Prefer the native resize mode; fall back to resizing <body> where
    // "native" is unsupported. Any-cast + catch: the plugin/mode may be
    // absent on some platform/version, and failure here must not prevent
    // the listeners below from registering.
    if (typeof keyboard.setResizeMode === "function") {
      try {
        await (keyboard as any).setResizeMode({ mode: "native" });
      } catch {
        try {
          await (keyboard as any).setResizeMode({ mode: "body" });
        } catch {
          // Resize mode unavailable — the CSS variable still tracks height.
        }
      }
    }

    const handles: ListenerHandle[] = [];

    const onKeyboardWillShow = (info: any): void => {
      const raw = Number(info?.height);
      const height = Number.isFinite(raw) && raw > 0 ? raw : 0;
      setKeyboardHeight(height);
    };
    const onKeyboardWillHide = (): void => {
      setKeyboardHeight(0);
    };

    try {
      const handle = await keyboard.addListener("keyboardWillShow", onKeyboardWillShow);
      if (handle && typeof handle.remove === "function") handles.push(handle);
    } catch {
      // Listener registration is best-effort.
    }
    try {
      const handle = await keyboard.addListener("keyboardWillHide", onKeyboardWillHide);
      if (handle && typeof handle.remove === "function") handles.push(handle);
    } catch {
      // Listener registration is best-effort.
    }

    let cleanedUp = false;
    return (): void => {
      if (cleanedUp) return;
      cleanedUp = true;
      for (const handle of handles) {
        try {
          void Promise.resolve(handle.remove()).catch(() => undefined);
        } catch {
          // Listener already gone — removal is best-effort.
        }
      }
      try {
        document.documentElement?.style.removeProperty(KEYBOARD_HEIGHT_VAR);
      } catch {
        // Style surface unavailable — nothing to clean up.
      }
    };
  } catch {
    return noop;
  }
}
