import { cleanup, fireEvent, render, screen } from "@testing-library/react";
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
  it("shows the built-in render as a full-bleed image, never an icon on a gradient", () => {
    const { container } = render(
      <div className="aspect-video w-40">
        <TemplateThumb template={{ id: "builtin-quote-card", name: "Quote Card", thumbnailUrl: null }} alt="Quote Card" eager />
      </div>,
    );
    const image = screen.getByAltText("Quote Card");
    expect(image.getAttribute("src")).toContain("template-thumbs/builtin-quote-card.webp");
    expect(image.className).toContain("object-cover");
    expect(container.querySelector("[data-template-thumb='builtin-quote-card']")).toBeTruthy();
    expect(container.querySelector("svg")).toBeNull();
    expect(container.querySelector("[data-template-thumb-fallback]")).toBeNull();
  });

  it("gives different built-ins different fallback thumbs, and the same built-in the same thumb every time", () => {
    const first = render(
      <>
        <TemplateThumb template={{ id: "builtin-quote-card", name: "Quote Card", thumbnailUrl: null }} alt="Quote Card" />
        <TemplateThumb template={{ id: "builtin-youtube-intro", name: "YouTube Intro", thumbnailUrl: null }} alt="YouTube Intro" />
      </>,
    );
    // Break both bundled renders: only then does the gradient + initials fallback take over.
    for (const image of first.container.querySelectorAll("img")) fireEvent.error(image);
    const fallbacks = [...first.container.querySelectorAll<HTMLElement>("[data-template-thumb-fallback]")];
    expect(fallbacks).toHaveLength(2);
    expect(fallbacks[0].textContent).toBe("QC");
    expect((fallbacks[0] as HTMLElement).style.background).toContain("linear-gradient");
    expect(fallbacks[0].textContent).not.toBe(fallbacks[1].textContent);
    expect(fallbacks[0].style.background).not.toBe(fallbacks[1].style.background);
    const expected = fallbacks[0].style.background;
    first.unmount();
    const second = render(<TemplateThumb template={{ id: "builtin-quote-card", name: "Quote Card", thumbnailUrl: null }} alt="Quote Card" />);
    fireEvent.error(screen.getByAltText("Quote Card"));
    expect(second.container.querySelector<HTMLElement>("[data-template-thumb-fallback]")?.style.background).toBe(expected);
  });

  it("renders the data-template-thumb host immediately for a template without its own thumbnail, before the lazy render lands", () => {
    const { container } = render(
      <TemplateThumb template={{ id: "cloud-e2e-1", name: "Cloud E2E", thumbnailUrl: null }} alt="Cloud E2E" />,
    );
    expect(container.querySelector('[data-template-thumb="cloud-e2e-1"]')).toBeTruthy();
    expect(container.querySelector('[data-template-thumb-fallback="cloud-e2e-1"]')).toBeTruthy();
    expect(screen.queryByAltText("Cloud E2E")).toBeNull();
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
