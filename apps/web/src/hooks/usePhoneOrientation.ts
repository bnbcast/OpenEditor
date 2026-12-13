import { useSyncExternalStore } from "react";
import { isNativeMobile } from "../native/capacitor-bridge";

export const PHONE_LANDSCAPE_QUERY =
  "(orientation: landscape) and (max-height: 500px) and (hover: none) and (pointer: coarse)";

/**
 * Native (Capacitor) landscape: orientation only. Large native screens
 * (tablets/foldables) can be landscape with height >500px, so the
 * height/pointer-capped query above would wrongly report portrait inside
 * the phone shell. The capped query stays unchanged for mobile web.
 */
export const NATIVE_PHONE_LANDSCAPE_QUERY = "(orientation: landscape)";

function landscapeQuery(): string {
  // isNativeMobile() is static for a given runtime (Capacitor is injected
  // before app JS runs), so choosing the query per snapshot is safe.
  return isNativeMobile() ? NATIVE_PHONE_LANDSCAPE_QUERY : PHONE_LANDSCAPE_QUERY;
}

function subscribe(onChange: () => void): () => void {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return () => {};
  }
  const media = window.matchMedia(landscapeQuery());
  media.addEventListener("change", onChange);
  return () => {
    media.removeEventListener("change", onChange);
  };
}

export function usePhoneOrientation(): { isPhoneLandscape: boolean } {
  const isPhoneLandscape = useSyncExternalStore(
    subscribe,
    () =>
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia(landscapeQuery()).matches,
    () => false,
  );
  return { isPhoneLandscape };
}
