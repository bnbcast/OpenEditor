import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { BUILTIN_TEMPLATES } from "@openreel/core";
import { TemplateThumb, bundledTemplateThumbnailUrl } from "./TemplateThumb";
import { templateFrameRect } from "./template-thumbnail";
import { CategoryTabs } from "./CategoryTabs";

afterEach(cleanup);

describe("bundledTemplateThumbnailUrl", () => {
  it("points every built-in template at its committed render", () => {
    for (const template of BUILTIN_TEMPLATES) {
      expect(bundledTemplateThumbnailUrl(template.id)).toMatch(new RegExp(`template-thumbs/${template.id}\\.webp$`));
    }
    expect(bundledTemplateThumbnailUrl("local-1")).toBeNull();
  });
});

describe("TemplateThumb", () => {
  it("shows a per-template gradient + initials for a built-in without its own thumbnail, not the generic city render", () => {
    const { container } = render(
      <div className="aspect-video w-40">
        <TemplateThumb template={{ id: "builtin-quote-card", name: "Quote Card", thumbnailUrl: null }} alt="Quote Card" eager />
      </div>,
    );
    expect(screen.queryByAltText("Quote Card")).toBeNull();
    const fallback = container.querySelector("[data-template-thumb-fallback]");
    expect(fallback).toBeTruthy();
    expect(fallback?.textContent).toBe("QC");
    expect((fallback as HTMLElement).style.background).toContain("linear-gradient");
  });

  it("gives different built-ins different fallback thumbs, and the same built-in the same thumb every time", () => {
    const first = render(
      <>
        <TemplateThumb template={{ id: "builtin-quote-card", name: "Quote Card", thumbnailUrl: null }} />
        <TemplateThumb template={{ id: "builtin-youtube-intro", name: "YouTube Intro", thumbnailUrl: null }} />
      </>,
    );
    const fallbacks = [...first.container.querySelectorAll<HTMLElement>("[data-template-thumb-fallback]")];
    expect(fallbacks).toHaveLength(2);
    expect(fallbacks[0].textContent).not.toBe(fallbacks[1].textContent);
    expect(fallbacks[0].style.background).not.toBe(fallbacks[1].style.background);
    const expected = fallbacks[0].style.background;
    first.unmount();
    const second = render(<TemplateThumb template={{ id: "builtin-quote-card", name: "Quote Card", thumbnailUrl: null }} />);
    expect(second.container.querySelector<HTMLElement>("[data-template-thumb-fallback]")?.style.background).toBe(expected);
  });

  it("prefers a template's own thumbnail", () => {
    render(<TemplateThumb template={{ id: "builtin-quote-card", name: "Q", thumbnailUrl: "data:image/png;base64,AAAA" }} alt="own" eager />);
    expect(screen.getByAltText("own").getAttribute("src")).toBe("data:image/png;base64,AAAA");
  });
});

describe("templateFrameRect", () => {
  it("fills the thumbnail for 16:9 templates and pillarboxes vertical ones at their own aspect", () => {
    expect(templateFrameRect({ width: 1920, height: 1080 })).toEqual({ x: 0, y: 0, width: 640, height: 360 });
    const vertical = templateFrameRect({ width: 1080, height: 1920 });
    expect(vertical.height).toBe(360);
    expect(vertical.width).toBe(Math.round(360 * (1080 / 1920)));
    expect(vertical.x).toBe(Math.round((640 - vertical.width) / 2));
  });

  it("letterboxes wide templates", () => {
    const wide = templateFrameRect({ width: 2400, height: 1000 });
    expect(wide.width).toBe(640);
    expect(wide.y).toBeGreaterThan(0);
  });
});

describe("CategoryTabs", () => {
  it("offers only platforms that have templates", () => {
    render(
      <CategoryTabs
        selectedCategory="all"
        onSelectCategory={() => undefined}
        categoryStats={{ all: 3, tiktok: 2, "youtube-video": 1 }}
      />,
    );
    expect(screen.getByRole("tab", { name: /TikTok/ })).toBeTruthy();
    expect(screen.getByRole("tab", { name: /YouTube/ })).toBeTruthy();
    for (const empty of ["Facebook", "Twitter/X", "LinkedIn", "Pinterest"]) {
      expect(screen.queryByRole("tab", { name: new RegExp(empty) }), empty).toBeNull();
    }
  });
});
