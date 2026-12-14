import { expect, test, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { join } from "node:path";

/**
 * S04 screenshot audit: phone LANDSCAPE (short height), real interactions.
 *
 * The mobile-pixel project (Pixel 7: Android UA, touch, hover:none /
 * pointer:coarse) only matches e2e/mobile/*.spec.ts (playwright.config.ts
 * testMatch), so this spec lives under e2e/mobile/ even though the audit
 * brief names it e2e/shots-04-mobile-landscape.spec.ts. A thin pointer spec
 * sits at that literal path.
 *
 * Landscape is forced with page.setViewportSize(844x390): that satisfies
 * PHONE_LANDSCAPE_QUERY "(orientation: landscape) and (max-height: 500px)
 * and (hover: none) and (pointer: coarse)" (usePhoneOrientation.ts), which
 * usePhoneEditor() folds into the phone shell (usePhoneEditor.ts) on top of
 * the Capacitor stub below (entry gate, cf. android-ui.spec.ts).
 *
 * Screenshots land in the per-spec subdir under OPENREEL_E2E_SCREENSHOT_DIR
 * (default test-results/shots/04-mobile-landscape/).
 * Every sheet step is wrapped: a failure to open/close one surface is
 * recorded (and screenshotted) without skipping the remaining surfaces.
 */

const OUT_DIR =
  process.env.SHOTS_04_DIR ??
  join(process.env.OPENREEL_E2E_SCREENSHOT_DIR ?? join(process.cwd(), "test-results", "shots"), "04-mobile-landscape");

const LANDSCAPE = { width: 844, height: 390 };
const PORTRAIT = { width: 390, height: 844 };

async function shot(page: Page, name: string): Promise<string> {
  const path = join(OUT_DIR, name);
  await page.screenshot({ path });
  console.log(`SHOT ${name}`);
  return path;
}

type RectInfo = {
  selector: string;
  found: boolean;
  x?: number; y?: number; width?: number; height?: number;
  right?: number; bottom?: number;
  scrollHeight?: number; clientHeight?: number;
};

/** Bounding boxes (viewport coords) for the given selectors, for clipping checks. */
async function rects(page: Page, selectors: string[]): Promise<RectInfo[]> {
  return page.evaluate((sels) => {
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    return sels.map((selector) => {
      const el = document.querySelector(selector) as HTMLElement | null;
      if (!el) return { selector, found: false };
      const r = el.getBoundingClientRect();
      return {
        selector,
        found: true,
        x: Math.round(r.x), y: Math.round(r.y),
        width: Math.round(r.width), height: Math.round(r.height),
        right: Math.round(r.right), bottom: Math.round(r.bottom),
        scrollHeight: el.scrollHeight, clientHeight: el.clientHeight,
        vw, vh,
      } as RectInfo;
    });
  }, selectors);
}

function logRects(label: string, infos: RectInfo[]) {
  for (const info of infos) {
    console.log(
      `RECT[${label}] ${info.selector} found=${info.found}` +
        (info.found
          ? ` x=${info.x} y=${info.y} w=${info.width} h=${info.height} right=${info.right} bottom=${info.bottom}` +
            ` scrollH=${info.scrollHeight} clientH=${info.clientHeight}`
          : ""),
    );
  }
}

/** Visible-but-off-viewport boxes (outside the scrollable sheet body). */
function offViewport(infos: RectInfo[], vw: number, vh: number): string[] {
  const bad: string[] = [];
  for (const info of infos) {
    if (!info.found) continue;
    if ((info.x ?? 0) < -1 || (info.y ?? 0) < -1 || (info.right ?? 0) > vw + 1 || (info.bottom ?? 0) > vh + 1) {
      bad.push(`${info.selector} x=${info.x} y=${info.y} right=${info.right} bottom=${info.bottom} (viewport ${vw}x${vh})`);
    }
  }
  return bad;
}

test("mobile landscape editor, sheets and rotation recover without clipping", async ({ page }) => {
  test.setTimeout(300_000);
  mkdirSync(OUT_DIR, { recursive: true });
  const failures: string[] = [];

  // Capacitor stub, same pattern as android-ui.spec.ts: native shell gate.
  // Seed tour/onboarding complete (shots-14 pattern) so the mograph tour
  // overlay cannot intercept dock/sheet clicks in the landscape editor.
  await page.addInitScript(() => {
    (window as any).Capacitor = {
      getPlatform: () => "android",
      isNativePlatform: () => true,
    };
    try {
      localStorage.setItem("openreel-onboarding-complete", "true");
      localStorage.setItem("openreel-mograph-tour-complete", "true");
    } catch { /* storage unavailable */ }
  });

  // Landscape BEFORE first load so the phone-landscape media queries match
  // on the very first render (no portrait flash / late relayout).
  await page.setViewportSize(LANDSCAPE);
  await page.goto("/");

  // ---------- Home in landscape ----------
  const home = page.locator(".mobile-project-home[data-platform='android']");
  await expect(home).toBeVisible({ timeout: 30_000 });
  await expect(page.getByRole("heading", { name: "Projects", exact: true })).toBeVisible();
  await page.waitForTimeout(800);
  await shot(page, "00-home-landscape.png");
  logRects("home", await rects(page, [
    ".mobile-project-header",
    ".mobile-new-project",
    ".mobile-project-quick",
    ".mobile-project-nav",
  ]));
  const homeMedia = await page.evaluate(() => ({
    w: window.innerWidth, h: window.innerHeight,
    landscape: window.matchMedia("(orientation: landscape) and (max-height: 500px)").matches,
    coarse: window.matchMedia("(pointer: coarse)").matches,
    hoverNone: window.matchMedia("(hover: none)").matches,
  }));
  console.log(`HOME-MEDIA ${JSON.stringify(homeMedia)}`);
  if (!homeMedia.landscape) failures.push(`home: landscape media query not matching ${JSON.stringify(homeMedia)}`);

  // ---------- Create a project (landscape-stretched New project menu) ----------
  await page.getByRole("button", { name: /New project/ }).click();
  await page.waitForTimeout(500);
  await shot(page, "00b-new-project-menu-landscape.png");
  const menuItem = page.getByRole("menuitem", { name: /Start empty/ }).first();
  await expect(menuItem).toBeVisible({ timeout: 10_000 });
  logRects("new-menu", await rects(page, ["[role='menu']"]));
  await menuItem.click();

  // ---------- Landscape editor initial (01-landscape.png) ----------
  const shell = page.locator(".editor-shell.editor-phone-landscape");
  await expect(shell).toBeVisible({ timeout: 60_000 });
  await expect(page.locator(".mobile-tool-dock")).toBeVisible({ timeout: 30_000 });
  await page.waitForTimeout(1_500);
  await shot(page, "01-landscape.png");
  const editorRects = await rects(page, [
    ".editor-shell",
    ".mobile-editor-topbar",
    ".mobile-editor-export",
    ".editor-stage",
    "#editor-panel-timeline",
    ".mobile-tool-dock",
    ".mobile-tool-button",
  ]);
  logRects("editor", editorRects);
  const dockButtons = await page.locator(".mobile-tool-button").evaluateAll((els) =>
    els.map((el) => {
      const r = el.getBoundingClientRect();
      return { label: el.textContent?.trim(), x: r.x, y: r.y, right: r.right, bottom: r.bottom, w: r.width, h: r.height };
    }),
  );
  console.log(`DOCK-BUTTONS ${JSON.stringify(dockButtons)}`);
  const timeline = editorRects.find((r) => r.selector === "#editor-panel-timeline");
  if (!timeline?.found || (timeline.height ?? 0) < 40) failures.push(`editor: timeline panel missing/too short ${JSON.stringify(timeline)}`);
  const clippedDock = dockButtons.filter((b) => b.bottom > LANDSCAPE.height + 1 || b.right > LANDSCAPE.width + 1 || b.y < 0);
  if (clippedDock.length) failures.push(`editor: dock buttons off-viewport ${JSON.stringify(clippedDock)}`);

  // Helper: open a sheet via a locator, screenshot, close via its close button.
  async function sheetStep(label: string, file: string, open: () => Promise<void>, sheetSel: string, closeLabel: string, extraSelectors: string[]) {
    try {
      await open();
      await page.waitForTimeout(900);
      await shot(page, file);
      const infos = await rects(page, [sheetSel, `${sheetSel} .mobile-sheet-heading`, `${sheetSel} .mobile-sheet-heading button`, ...extraSelectors]);
      logRects(label, infos);
      const bad = offViewport(infos.filter((i) => !i.selector.includes("primary") && !i.selector.includes("content")), LANDSCAPE.width, LANDSCAPE.height);
      // Heading + its close button must be on-screen; a primary action may sit
      // below the fold inside the sheet scroll area (reachable by scroll) -
      // record that separately instead of calling it clipped.
      for (const b of bad) failures.push(`${label}: off-viewport ${b}`);
      const scroll = await page.locator(`${sheetSel} .mobile-sheet-scroll`).first().evaluate((el) => {
        const viewport = el.querySelector("[data-radix-scroll-area-viewport]") as HTMLElement | null;
        return { scrollHeight: viewport?.scrollHeight ?? el.scrollHeight, clientHeight: viewport?.clientHeight ?? el.clientHeight };
      }).catch(() => null);
      console.log(`SHEET-SCROLL[${label}] ${JSON.stringify(scroll)}`);
      // Close via the sheet's own close button.
      const close = page.getByRole("button", { name: closeLabel });
      if (await close.first().isVisible().catch(() => false)) {
        await close.first().click();
      } else {
        await page.keyboard.press("Escape");
      }
      await page.waitForTimeout(600);
    } catch (err) {
      failures.push(`${label}: step failed: ${err instanceof Error ? err.message.split("\n")[0] : String(err)}`);
      await shot(page, file).catch(() => undefined);
      await page.keyboard.press("Escape").catch(() => undefined);
      await page.waitForTimeout(400);
    }
  }

  // ---------- Export sheet ----------
  await sheetStep(
    "export", "02-export-sheet-landscape.png",
    async () => { await page.locator(".mobile-editor-export").click(); },
    ".mobile-export-sheet", "Close export",
    [".mobile-export-primary", ".mobile-export-content"],
  );

  // ---------- Captions sheet (dock "Captions") ----------
  await sheetStep(
    "captions", "03-captions-sheet-landscape.png",
    async () => { await page.getByRole("button", { name: "Captions" }).click(); },
    ".mobile-caption-sheet", "Close captions",
    [".mobile-caption-primary", ".mobile-caption-content"],
  );

  // ---------- AI sheet (header "AI assist") ----------
  await sheetStep(
    "ai", "04-ai-sheet-landscape.png",
    async () => { await page.getByRole("button", { name: "AI assist" }).click(); },
    ".mobile-ai-sheet", "Close AI assist",
    [".mobile-ai-composer", ".mobile-ai-content"],
  );

  // ---------- All-tools sheet (dock "Edit") ----------
  await sheetStep(
    "tools", "05-tools-sheet-landscape.png",
    async () => { await page.locator(".mobile-tool-button", { hasText: "Edit" }).first().click(); },
    ".mobile-tools-sheet", "Close all tools",
    [".mobile-tools-content", ".mobile-tools-search"],
  );

  // ---------- Text / Audio / Effects panels (dock -> media panel, right column) ----------
  async function panelStep(label: string, file: string, dockLabel: string) {
    try {
      await page.locator(".mobile-tool-button", { hasText: dockLabel }).first().click();
      await page.waitForTimeout(900);
      await shot(page, file);
      const infos = await rects(page, [
        ".mobile-panel-heading",
        "#editor-panel-media",
        ".editor-stage",
        ".mobile-tool-dock",
      ]);
      logRects(label, infos);
      const bad = offViewport(infos, LANDSCAPE.width, LANDSCAPE.height);
      for (const b of bad) failures.push(`${label}: off-viewport ${b}`);
      const back = page.getByRole("button", { name: "Back to timeline" });
      if (await back.isVisible().catch(() => false)) await back.click();
      await page.waitForTimeout(600);
    } catch (err) {
      failures.push(`${label}: step failed: ${err instanceof Error ? err.message.split("\n")[0] : String(err)}`);
      await shot(page, file).catch(() => undefined);
    }
  }
  await panelStep("text", "06-text-panel-landscape.png", "Text");
  await panelStep("audio", "07-audio-panel-landscape.png", "Audio");
  await panelStep("effects", "08-effects-panel-landscape.png", "Effects");

  // ---------- Rotate back to portrait mid-session ----------
  await page.setViewportSize(PORTRAIT);
  await page.waitForTimeout(1_200);
  await shot(page, "09-portrait-after-rotate.png");
  const portraitState = await page.evaluate(() => {
    const shellEl = document.querySelector(".editor-shell");
    const dock = document.querySelector(".mobile-tool-dock");
    const r = dock?.getBoundingClientRect();
    return {
      shellClass: shellEl?.className ?? null,
      isLandscape: shellEl?.classList.contains("editor-phone-landscape") ?? null,
      dock: r ? { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height), bottom: Math.round(r.bottom) } : null,
      w: window.innerWidth, h: window.innerHeight,
    };
  });
  console.log(`PORTRAIT-AFTER-ROTATE ${JSON.stringify(portraitState)}`);
  if (portraitState.isLandscape) failures.push("rotate: .editor-phone-landscape still present in portrait");

  // ---------- Rotate back to landscape; layout must recover ----------
  await page.setViewportSize(LANDSCAPE);
  await page.waitForTimeout(1_200);
  await shot(page, "10-landscape-again.png");
  await expect(page.locator(".editor-shell.editor-phone-landscape")).toBeVisible({ timeout: 15_000 }).catch(() => {
    failures.push("rotate-back: .editor-phone-landscape not restored in landscape");
  });

  // ---------- Back to Home, rotate there too ----------
  try {
    await page.getByRole("button", { name: "Close project" }).click();
    await expect(page.locator(".mobile-project-home")).toBeVisible({ timeout: 30_000 });
    await page.waitForTimeout(800);
    await shot(page, "11-home-landscape-back.png");
    logRects("home-back", await rects(page, [".mobile-project-header", ".mobile-new-project", ".mobile-project-nav"]));
  } catch (err) {
    failures.push(`home-back: ${err instanceof Error ? err.message.split("\n")[0] : String(err)}`);
    await shot(page, "11-home-landscape-back.png").catch(() => undefined);
  }

  console.log(`S04-FAILURES ${JSON.stringify(failures)}`);
  expect(failures, `landscape defects:\n${failures.join("\n")}`).toEqual([]);
});
