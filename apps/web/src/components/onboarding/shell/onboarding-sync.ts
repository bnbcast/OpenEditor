import { useOnboardingStore, toOnboardingMirror, type OnboardingState } from "../../../stores/onboarding-store";
import type { OpenReelOnboardingMirror } from "../../../types/global";

type Snapshot = Pick<OnboardingState, "status" | "skippedBy" | "persona" | "path" | "completedAt">;

function snapshotKey(s: Snapshot): string {
  return [s.status, s.skippedBy, s.persona, s.path, s.completedAt].join("|");
}

function whenIdle(cb: () => void): () => void {
  if (typeof window.requestIdleCallback === "function") {
    const h = window.requestIdleCallback(cb, { timeout: 2000 });
    return () => window.cancelIdleCallback(h);
  }
  const h = window.setTimeout(cb, 300);
  return () => window.clearTimeout(h);
}

/**
 * Canonical `bridge.get()` (Electron preload; Tauri shim over
 * `onboarding_get_state -> Option<Mirror>`) resolves a bare `Mirror | null`
 * (Rust `None` -> `null`). Unwrap a `{ state }` envelope if a bridge layer ever
 * adds one and fold undefined/non-object results to `null`, so `applyMirror`
 * and the seeding check only ever see `Mirror | null`. A bare mirror carries
 * `status` and no `state` key, so it passes through untouched.
 */
function unwrapMirror(value: unknown): OpenReelOnboardingMirror | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  if (!("status" in record) && "state" in record) {
    const state = record.state;
    return state && typeof state === "object" && !Array.isArray(state)
      ? (state as OpenReelOnboardingMirror)
      : null;
  }
  return value as OpenReelOnboardingMirror;
}

/**
 * Keeps the main-process mirror (userData/onboarding.json) in step with the store, so a cleared
 * renderer profile does not re-onboard a returning user. The mirror is read once at idle after first
 * paint (not layout-critical). Automation skips are never written (main refuses them too).
 */
export function installOnboardingSync(): () => void {
  const bridge = typeof window !== "undefined" ? window.openreel?.onboarding : undefined;
  if (!bridge) return () => undefined;

  // `bridge.set` takes the bare mirror (global.d.ts); the invoke-layer
  // `{ state: mirror }` wrapping for Rust `onboarding_set_state(state)` is
  // the Tauri bridge's job, and the Electron preload passes the mirror
  // through directly. Sending `{ state }` from here would double-wrap on
  // Tauri and fail the Electron mirror schema. Never throws/rejects into
  // the store subscription, even if a bridge `set` is absent or sync-throws.
  const setMirror = (mirror: OpenReelOnboardingMirror): Promise<void> => {
    try {
      return Promise.resolve(bridge.set(mirror)).catch(() => undefined);
    } catch {
      return Promise.resolve(undefined);
    }
  };

  let last = snapshotKey(useOnboardingStore.getState());
  const cancelIdle = whenIdle(() => {
    Promise.resolve()
      .then(() => bridge.get())
      .then((raw) => {
        const mirror = unwrapMirror(raw);
        const store = useOnboardingStore.getState();
        store.applyMirror(mirror);
        // A status derived from legacy flags never changes afterwards, so the subscription below would
        // never write it. Seed the mirror once when there is none (a cleared profile must not re-onboard).
        const after = useOnboardingStore.getState();
        if (mirror === null && after.status !== "unseen" && after.skippedBy !== "automation") {
          last = snapshotKey(after);
          return setMirror(toOnboardingMirror(after));
        }
        return undefined;
      })
      .catch(() => undefined);
  });

  const unsubscribe = useOnboardingStore.subscribe((state) => {
    const key = snapshotKey(state);
    if (key === last) return;
    last = key;
    if (state.skippedBy === "automation") return;
    void setMirror(toOnboardingMirror(state));
  });
  return () => {
    cancelIdle();
    unsubscribe();
  };
}
