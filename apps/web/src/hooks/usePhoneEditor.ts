import { isMobileBrowser } from "../components/MobileBlocker";
import { isNativeMobile } from "../native/capacitor-bridge";
import { PHONE_LANDSCAPE_QUERY } from "./usePhoneOrientation";
import { useSyncExternalStore } from "react";

const PHONE_QUERY = "(max-width: 600px) and (hover: none) and (pointer: coarse)";
// Landscape phones (>600px wide, short height) use the phone shell too —
// widening this single source of truth flips Toolbar/Preview/Timeline/
// Chat/Export consistently instead of split-brain per-component checks.
const QUERIES = [PHONE_QUERY, PHONE_LANDSCAPE_QUERY];

const subscribe = (change: () => void) => {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return () => {};
  const lists = QUERIES.map((q) => window.matchMedia(q));
  lists.forEach((list) => list.addEventListener("change", change));
  return () => lists.forEach((list) => list.removeEventListener("change", change));
};

export function usePhoneEditor(): boolean {
  const compact = useSyncExternalStore(subscribe,
    () => typeof window !== "undefined" && typeof window.matchMedia === "function"
      && QUERIES.some((q) => window.matchMedia(q).matches),
    () => false);
  // A resized desktop browser (including touch laptops) must stay in the
  // desktop workspace. Mobile browsers are redirected at the entry point.
  return compact && typeof window !== "undefined" && window.openreel?.platform !== "desktop"
    && typeof navigator !== "undefined" && (isMobileBrowser(navigator) || isNativeMobile());
}
