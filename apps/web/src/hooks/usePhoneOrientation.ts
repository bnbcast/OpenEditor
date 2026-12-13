import { useSyncExternalStore } from "react";

export const PHONE_LANDSCAPE_QUERY =
  "(orientation: landscape) and (max-height: 500px) and (hover: none) and (pointer: coarse)";

function subscribe(onChange: () => void): () => void {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return () => {};
  }
  const media = window.matchMedia(PHONE_LANDSCAPE_QUERY);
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
      window.matchMedia(PHONE_LANDSCAPE_QUERY).matches,
    () => false,
  );
  return { isPhoneLandscape };
}
