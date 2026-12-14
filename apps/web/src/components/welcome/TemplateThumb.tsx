import React, { useEffect, useMemo, useRef, useState } from "react";
import type { ScriptableTemplate } from "@openreel/core";

/** The part of a catalog entry a thumbnail needs. */
export interface TemplateThumbSource {
  readonly id: string;
  readonly name: string;
  readonly thumbnailUrl: string | null;
  /** Template category when the caller has it (tints the no-thumbnail fallback). */
  readonly category?: string;
  /** Social-media category when the caller has it (used when there is no template category). */
  readonly socialCategory?: string;
  readonly template?: ScriptableTemplate;
}

/** Thumbnails of the built-in templates are rendered at build time and committed (see scripts/render-template-thumbs). */
export const bundledTemplateThumbnailUrl = (id: string): string | null =>
  id.startsWith("builtin-") ? `${import.meta.env.BASE_URL}template-thumbs/${id}.webp` : null;

/** Deterministic FNV-1a hash of a template id, so its fallback thumb is stable across renders. */
const hashTemplateId = (id: string): number => {
  let hash = 2166136261;
  for (let i = 0; i < id.length; i++) hash = Math.imul(hash ^ id.charCodeAt(i), 16777619);
  return hash >>> 0;
};

/** Base hues per template / social category; the per-id hash rotates within the family. */
const CATEGORY_HUES: Record<string, number> = {
  youtube: 4,
  "youtube-video": 4,
  "youtube-shorts": 348,
  tiktok: 190,
  instagram: 285,
  "instagram-reels": 285,
  "instagram-stories": 310,
  "instagram-post": 265,
  business: 168,
  promo: 24,
  personal: 130,
  slideshow: 38,
  "intro-outro": 330,
  intro: 330,
  outro: 300,
  "lower-third": 215,
  "social-media": 258,
  facebook: 217,
  twitter: 199,
  linkedin: 205,
  pinterest: 350,
  motion: 242,
  custom: 210,
};

/** Monogram from the first two words of the name ("YouTube Intro" -> "YI"), falling back to the id. */
const initialsFor = (name: string, id: string): string => {
  const words = name.match(/[A-Za-z0-9]+/g) ?? [];
  if (words.length >= 2) return `${words[0]?.[0] ?? ""}${words[1]?.[0] ?? ""}`.toUpperCase();
  if (words.length === 1) return (words[0]?.[0] ?? "").toUpperCase();
  const clean = id.replace(/[^A-Za-z0-9]/g, "");
  return (clean[0] ?? "?").toUpperCase();
};

/**
 * Per-template gradient for templates without a thumbnail of their own: the category hue
 * rotated by a hash of the id (plus a hashed angle/end hue), so no two cards share a thumb.
 */
const fallbackBackgroundFor = (template: TemplateThumbSource): string => {
  const hash = hashTemplateId(template.id);
  const base =
    CATEGORY_HUES[template.category ?? ""] ??
    CATEGORY_HUES[template.socialCategory ?? ""] ??
    hash % 360;
  const hue = (base + (hash % 49) - 24 + 360) % 360;
  const hue2 = (hue + 45 + ((hash >>> 8) % 70)) % 360;
  const angle = 115 + (hash % 6) * 20;
  return `linear-gradient(${angle}deg, hsl(${hue} 68% 44%) 0%, hsl(${hue2} 72% 30%) 100%)`;
};

/**
 * One template thumbnail for every surface (one instance per template: callers key it by id):
 * a template's own thumbnail always wins, then the committed build-time render for built-ins
 * (`bundledTemplateThumbnailUrl`), otherwise a frame the lazy renderer draws once the card is
 * near the viewport. While that render is pending — or when no image is available at all, e.g.
 * a cloud/saved template still waiting on its runtime render or a bundled render that failed
 * to load — the box shows a deterministic per-template gradient + initials instead of a blank
 * skeleton. The host element (`data-template-thumb="<id>"`) is always rendered immediately.
 * Fills its (16:9) parent.
 */
export const TemplateThumb: React.FC<{
  template: TemplateThumbSource;
  className?: string;
  alt?: string;
  eager?: boolean;
}> = ({ template, className = "", alt = "", eager = false }) => {
  const [broken, setBroken] = useState(false);
  const [drawn, setDrawn] = useState<string | null>(null);
  const host = useRef<HTMLDivElement>(null);
  const src =
    drawn ?? (broken ? null : (template.thumbnailUrl ?? bundledTemplateThumbnailUrl(template.id)));
  const fallbackBackground = useMemo(
    () => fallbackBackgroundFor(template),
    [template],
  );
  const initials = useMemo(
    () => initialsFor(template.name, template.id),
    [template.id, template.name],
  );

  // A reused instance (e.g. the preview hero) must not keep the previous template's render.
  useEffect(() => {
    setBroken(false);
    setDrawn(null);
  }, [template.id]);

  useEffect(() => {
    // Only templates with no image at all reach the lazy runtime render: no own thumbnail,
    // no bundled render (built-ins normally stop there), and no drawn frame yet. A built-in
    // whose bundled render failed to load (`broken`) also lands here, with the gradient
    // fallback on screen until — and unless — the runtime render produces a frame.
    if (src) return undefined;
    let cancelled = false;
    let stop: (() => void) | undefined;
    void import("./template-thumbnail").then((m) => {
      if (!cancelled) stop = m.renderWhenVisible(host.current, template, setDrawn);
    });
    return () => {
      cancelled = true;
      stop?.();
    };
  }, [src, template]);

  return (
    <div ref={host} data-template-thumb={template.id} className={`relative h-full w-full overflow-hidden bg-bg-3 ${className}`}>
      {src ? (
        <img
          src={src}
          alt={alt}
          loading={eager ? "eager" : "lazy"}
          decoding="async"
          draggable={false}
          onError={() => setBroken(true)}
          className="absolute inset-0 h-full w-full object-cover"
        />
      ) : (
        <div
          aria-hidden="true"
          data-template-thumb-fallback={template.id}
          className="absolute inset-0 flex items-center justify-center select-none"
          style={{ background: fallbackBackground }}
        >
          <span className="text-2xl font-bold tracking-widest text-white/95 drop-shadow-[0_2px_8px_rgba(0,0,0,0.45)]">
            {initials}
          </span>
        </div>
      )}
    </div>
  );
};
