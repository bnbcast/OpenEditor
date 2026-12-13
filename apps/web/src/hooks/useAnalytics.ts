import { useCallback } from "react";

// Fork hardening: analytics/telemetry removed. This module previously
// dynamically loaded posthog-js and captured events (project_created,
// project_opened, template_used, project_exported, pageview/pageleave) to an
// operator-configured external host whenever API key/host env vars were set.
// track()/identify() are now deliberate no-ops: no SDK is imported, nothing
// is collected, and nothing leaves the device. Call sites are intentionally
// preserved so removing them later is optional cleanup, not a requirement.

type EventProperties = Record<string, string | number | boolean | null>;

export function useAnalytics() {
  const track = useCallback((_event: string, _properties?: EventProperties) => {
    // no-op: telemetry capture disabled in this fork
  }, []);

  const identify = useCallback((_userId: string, _properties?: EventProperties) => {
    // no-op: telemetry capture disabled in this fork
  }, []);

  return { track, identify, isEnabled: false };
}

export const AnalyticsEvents = {
  PROJECT_CREATED: "project_created",
  PROJECT_OPENED: "project_opened",
  PROJECT_EXPORTED: "project_exported",
  CLIP_ADDED: "clip_added",
  TEXT_ADDED: "text_added",
  EFFECT_APPLIED: "effect_applied",
  PARTICLE_EFFECT_ADDED: "particle_effect_added",
  TEMPLATE_USED: "template_used",
} as const;
