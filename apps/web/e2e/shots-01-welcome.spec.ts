import { expect, test, type Page } from "@playwright/test";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

/** S01 screenshot audit — DESKTOP WELCOME / PROJECT HOME at 1600x900. Real clicks, full-page shots before/after each destination. Fresh context per test = first run. */
const SHOT_DIR = join(process.env.OPENREEL_E2E_SCREENSHOT_DIR ?? join(process.cwd(), "test-results", "shots"), "01-welcome");
test.use({ viewport: { width: 1600, height: 900 } });
function ensureDir() { mkdirSync(SHOT_DIR, { recursive: true }); }
async function shot(page: Page, name: string) {
  ensureDir();
  await page.screenshot({ path: join(SHOT_DIR, name), fullPage: true });
  console.log(`SHOT ${name} url=${page.url()}`);
}
interface InvItem { tag: string; role: string; name: string; text: string; type?: string; placeholder?: string; disabled?: boolean; checked?: string | null; href?: string; testid?: string; }
async function inventory(page: Page, label: string): Promise<InvItem[]> {
  const items: InvItem[] = await page.evaluate(() => {
    const els = Array.from(document.querySelectorAll('button, a[href], [role="tab"], [role="switch"], [role="checkbox"], [role="radio"], input, select, textarea, [role="link"], [role="menuitem"], summary')) as HTMLElement[];
    const out: any[] = [];
    for (const el of els) {
      const r = el.getBoundingClientRect();
      const cs = getComputedStyle(el);
      if (r.width === 0 || r.height === 0 || cs.display === "none" || cs.visibility === "hidden") continue;
      if (el.closest('[aria-hidden="true"]')) continue;
      const raw = (el.innerText || el.textContent || "").replace(/\s+/g, " ").trim().slice(0, 160);
      const name = el.getAttribute("aria-label") || (el as HTMLInputElement).placeholder || raw;
      out.push({
        tag: el.tagName.toLowerCase(),
        role: el.getAttribute("role") || "",
        name: name.slice(0, 160),
        text: raw,
        type: (el as HTMLInputElement).type || undefined,
        placeholder: (el as HTMLInputElement).placeholder || undefined,
        disabled: (el as HTMLButtonElement).disabled || el.getAttribute("aria-disabled") === "true" || undefined,
        checked: el.getAttribute("aria-checked"),
        href: (el as HTMLAnchorElement).href || undefined,
        testid: el.getAttribute("data-testid") || undefined,
      });
    }
    return out;
  });
  ensureDir();
  writeFileSync(join(SHOT_DIR, `inventory-${label}.json`), JSON.stringify(items, null, 2), "utf8");
  console.log(`INVENTORY[${label}] count=${items.length}`);
  for (const it of items) {
    console.log(` INV[${label}] <${it.tag}${it.role ? ` role=${it.role}` : ""}${it.type ? ` type=${it.type}` : ""}> name=${JSON.stringify(it.name)}${it.placeholder ? ` placeholder=${JSON.stringify(it.placeholder)}` : ""}${it.href ? ` href=${it.href}` : ""}${it.disabled ? " DISABLED" : ""}${it.checked != null ? ` checked=${it.checked}` : ""}${it.testid ? ` testid=${it.testid}` : ""}`);
  }
  return items;
}
async function hookInfo(page: Page) {
  try {
    return await page.evaluate(() => {
      const w: any = window as any;
      const e = w.__openreelE2E;
      if (!e) return { hook: false };
      const p = e.project?.getState?.()?.project;
      return { hook: true, projectName: p?.name ?? null, projectId: p?.id ?? null, width: p?.settings?.width ?? null, height: p?.settings?.height ?? null, frameRate: p?.settings?.frameRate ?? null, tracks: p?.timeline?.tracks?.length ?? null };
    });
  } catch (err: any) {
    return { hook: "error", message: String(err?.message ?? err) };
  }
}
async function gotoWelcome(page: Page, failures: string[]) {
  await page.goto("/");
  const ok = await page.getByText("From idea to export.").first().waitFor({ state: "visible", timeout: 60000 }).then(() => true).catch(() => false);
  if (!ok) {
    const ok2 = await page.getByRole("button", { name: /Create Horizontal project/ }).first().waitFor({ state: "visible", timeout: 5000 }).then(() => true).catch(() => false);
    if (!ok2) failures.push("welcome home never became visible after goto('/')");
  }
  await page.waitForTimeout(800);
}
async function expectEditor(page: Page, failures: string[], label: string) {
  const ok = await page.locator('canvas[aria-label^="Program frame"]').first().waitFor({ state: "visible", timeout: 60000 }).then(() => true).catch(() => false);
  if (!ok) failures.push(`${label}: editor Program canvas never appeared url=${page.url()}`);
  await page.waitForTimeout(1500);
  console.log(`HOOK[${label}] ${JSON.stringify(await hookInfo(page))}`);
  return ok;
}
async function logPresence(page: Page, label: string) {
  const textboxes = await page.getByRole("textbox").count().catch(() => -1);
  const fileInputs = await page.locator('input[type="file"]').count();
  const settings = await page.getByRole("button", { name: /settings/i }).count().catch(() => -1);
  const help = await page.getByRole("button", { name: /help/i }).count().catch(() => -1);
  const links = await page.getByRole("link").count().catch(() => -1);
  console.log(`PRESENCE[${label}] textboxes=${textboxes} fileInputs=${fileInputs} settingsButtons=${settings} helpButtons=${help} links=${links}`);
}
test.beforeEach(async ({ page }) => {
  ensureDir();
  page.on("pageerror", (e) => console.log(`PAGEERROR ${e.message.slice(0, 300)}`));
  page.on("console", (m) => { if (m.type() === "error") console.log(`CONSOLE_ERROR ${m.text().slice(0, 300)}`); });
});

test("01 initial welcome inventory", async ({ page }) => {
  test.setTimeout(180000);
  const failures: string[] = [];
  await gotoWelcome(page, failures);
  await shot(page, "01-initial.png");
  const inv = await inventory(page, "01-initial");
  await page.evaluate(() => { const el = document.querySelector('[data-testid="welcome-scroller"]'); if (el) el.scrollTop = el.scrollHeight; });
  await page.waitForTimeout(400);
  await shot(page, "01-initial-bottom.png");
  await inventory(page, "01-initial-bottom");
  await page.evaluate(() => { const el = document.querySelector('[data-testid="welcome-scroller"]'); if (el) el.scrollTop = 0; });
  const required = [
    { re: /Create Vertical project/, label: "Create Vertical project card" },
    { re: /Create Horizontal project/, label: "Create Horizontal project card" },
    { re: /Create Square project/, label: "Create Square project card" },
    { re: /Browse templates/, label: "Browse templates button" },
    { re: /Recent projects/, label: "Recent projects button" },
    { re: /Open editor/, label: "Open editor button" },
  ];
  for (const r of required) {
    const vis = await page.getByRole("button", { name: r.re }).first().isVisible().catch(() => false);
    console.log(`CHECK initial ${r.label}: ${vis ? "VISIBLE" : "MISSING"}`);
    if (!vis) failures.push(`initial: missing ${r.label}`);
  }
  await logPresence(page, "01-initial");
  const band = await page.getByTestId("onboarding-path-band").count();
  const setupBtn = await page.getByRole("button", { name: /^Setup$/ }).count();
  const tiles: Record<string, boolean> = {};
  for (const t of ["Edit with AI", "Learn to edit", "I already edit", "Connect an agent", "Skip setup"]) {
    tiles[t] = await page.getByRole("button", { name: new RegExp(t) }).first().isVisible().catch(() => false);
  }
  const sh = inv.filter((i) => /settings|help|documentation|about/i.test(i.name)).map((i) => i.name);
  console.log(`PRESENCE initial pathBand=${band} setupBtn=${setupBtn} settingsHelp=${JSON.stringify(sh)} tiles=${JSON.stringify(tiles)}`);
  expect(failures, failures.join("\n")).toEqual([]);
});

test("02 new Horizontal project opens empty editor", async ({ page }) => {
  test.setTimeout(240000);
  const failures: string[] = [];
  await gotoWelcome(page, failures);
  await shot(page, "02-before-horizontal.png");
  await page.getByRole("button", { name: /Create Horizontal project/ }).first().click();
  await page.waitForTimeout(600);
  await shot(page, "02-create-horizontal-clicked.png").catch(() => undefined);
  await expectEditor(page, failures, "horizontal");
  await shot(page, "03-horizontal-editor.png");
  await inventory(page, "03-horizontal-editor");
  await logPresence(page, "03-horizontal-editor");
  expect(failures, failures.join("\n")).toEqual([]);
});

test("03 new Vertical project opens empty editor", async ({ page }) => {
  test.setTimeout(240000);
  const failures: string[] = [];
  await gotoWelcome(page, failures);
  await shot(page, "04-before-vertical.png");
  await page.getByRole("button", { name: /Create Vertical project/ }).first().click();
  await page.waitForTimeout(600);
  await expectEditor(page, failures, "vertical");
  await shot(page, "05-vertical-editor.png");
  await inventory(page, "05-vertical-editor");
  await logPresence(page, "05-vertical-editor");
  expect(failures, failures.join("\n")).toEqual([]);
});

test("04 new Square project opens empty editor", async ({ page }) => {
  test.setTimeout(240000);
  const failures: string[] = [];
  await gotoWelcome(page, failures);
  await shot(page, "06-before-square.png");
  await page.getByRole("button", { name: /Create Square project/ }).first().click();
  await page.waitForTimeout(600);
  await expectEditor(page, failures, "square");
  await shot(page, "07-square-editor.png");
  await inventory(page, "07-square-editor");
  await logPresence(page, "07-square-editor");
  expect(failures, failures.join("\n")).toEqual([]);
});

test("05 Open editor button opens editor", async ({ page }) => {
  test.setTimeout(240000);
  const failures: string[] = [];
  await gotoWelcome(page, failures);
  await shot(page, "08-before-open-editor.png");
  await page.getByRole("button", { name: /Open editor/ }).first().click();
  await page.waitForTimeout(600);
  await expectEditor(page, failures, "open-editor");
  await shot(page, "09-open-editor.png");
  await inventory(page, "09-open-editor");
  await logPresence(page, "09-open-editor");
  expect(failures, failures.join("\n")).toEqual([]);
});

test("06 templates gallery, category, search, preview modal, back", async ({ page }) => {
  test.setTimeout(600000);
  const failures: string[] = [];
  await gotoWelcome(page, failures);
  await shot(page, "10-before-templates.png");
  await page.getByRole("button", { name: /Browse templates/ }).first().click();
  const search = page.getByRole("textbox", { name: /Search templates/ }).first();
  const searchOk = await search.waitFor({ state: "visible", timeout: 60000 }).then(() => true).catch(() => false);
  if (!searchOk) failures.push("templates: Search templates textbox never appeared");
  await page.waitForFunction(() => !/Loading templates/.test(document.body.innerText), undefined, { timeout: 120000 })
    .catch(() => failures.push("templates: Loading templates never settled within 120s"));
  await page.waitForTimeout(1000);
  await shot(page, "11-templates-gallery.png");
  const inv = await inventory(page, "11-templates-gallery");
  const cardNames = inv.filter((i) => i.tag === "button" && i.role === "" && i.name && i.name !== i.text && !/^(Back|Previous|Next|Retry)/i.test(i.name)).map((i) => i.name);
  console.log(`TEMPLATES cards count=${cardNames.length} ${JSON.stringify(cardNames.slice(0, 40))}`);
  await page.mouse.move(800, 450);
  await page.mouse.wheel(0, 1400);
  await page.waitForTimeout(600);
  await shot(page, "11-templates-gallery-scrolled.png");
  await page.mouse.wheel(0, -1400);
  await page.waitForTimeout(400);
  const tabs = page.getByRole("tab");
  const tabCount = await tabs.count();
  const tabNames: string[] = [];
  for (let i = 0; i < tabCount; i++) tabNames.push(((await tabs.nth(i).innerText().catch(() => "")) || "").replace(/\s+/g, " ").trim());
  console.log(`TEMPLATES tabs count=${tabCount} ${JSON.stringify(tabNames)}`);
  if (tabCount > 1) {
    const ti = tabNames.findIndex((n) => /youtube|tiktok|instagram/i.test(n));
    const idx = ti >= 0 ? ti : 1;
    await tabs.nth(idx).click().catch((e) => failures.push(`templates category tab click failed: ${e.message}`));
    await page.waitForTimeout(1200);
    await shot(page, "12-templates-category.png");
    console.log(`TEMPLATES category clicked=${JSON.stringify(tabNames[idx])}`);
    const allIdx = tabNames.findIndex((n) => /^All/.test(n));
    if (allIdx >= 0) await tabs.nth(allIdx).click().catch(() => undefined);
    await page.waitForTimeout(800);
  } else {
    console.log("TEMPLATES category tabs: NOT_PRESENT (<=1)");
  }
  if (searchOk) {
    await search.fill("zzz-no-match-01-welcome");
    await page.waitForTimeout(800);
    const noTpl = await page.getByText("No templates found").first().isVisible().catch(() => false);
    console.log(`TEMPLATES search-nomatch shown=${noTpl}`);
    if (!noTpl) failures.push("templates search no-match: 'No templates found' not shown");
    await shot(page, "13-templates-search-nomatch.png");
    await search.fill("");
    await page.waitForTimeout(800);
    if (cardNames.length) {
      const first = cardNames[0];
      const words = first.split(/[^A-Za-z0-9]+/).filter((w) => w.length >= 4);
      const term = words[0] || first;
      await search.fill(term);
      await page.waitForTimeout(1000);
      await shot(page, "14-templates-search-match.png");
      const filtered = await inventory(page, "14-templates-search-match");
      const still = filtered.some((i) => i.name === first);
      console.log(`TEMPLATES search-match term=${JSON.stringify(term)} first=${JSON.stringify(first)} still=${still}`);
      if (!still) failures.push(`templates search-match: ${JSON.stringify(first)} missing after searching ${JSON.stringify(term)}`);
      const card = page.getByRole("button", { name: first }).first();
      const vis = await card.isVisible().catch(() => false);
      if (!vis) {
        failures.push(`templates preview: card not visible ${JSON.stringify(first)}`);
      } else {
        await card.click();
        const dialog = page.getByRole("dialog").first();
        const dlgOk = await dialog.waitFor({ state: "visible", timeout: 60000 }).then(() => true).catch(() => false);
        console.log(`TEMPLATES preview dialog=${dlgOk}`);
        if (!dlgOk) failures.push("templates preview: dialog never appeared after clicking a template card");
        await page.waitForTimeout(800);
        await shot(page, "15-template-preview-modal.png");
        await inventory(page, "15-template-preview-modal");
        if (dlgOk) {
          const cancel = page.getByRole("button", { name: /^Cancel$/ }).first();
          if (await cancel.isVisible().catch(() => false)) await cancel.click();
          else await page.getByRole("button", { name: /Close dialog/ }).first().click().catch(() => undefined);
          await page.waitForTimeout(800);
          const gone = !(await page.getByRole("dialog").first().isVisible().catch(() => false));
          console.log(`TEMPLATES preview closed=${gone}`);
          if (!gone) failures.push("templates preview: dialog still open after Cancel/Close");
          await shot(page, "16-templates-after-modal-close.png");
        }
      }
    } else {
      failures.push("templates: zero template cards present in gallery");
    }
  }
  const back = page.getByRole("button", { name: /Back/ }).first();
  if (await back.isVisible().catch(() => false)) await back.click();
  else failures.push("templates back: Back button not visible");
  await page.waitForTimeout(1000);
  const home = await page.getByRole("button", { name: /Create Horizontal project/ }).first().isVisible().catch(() => false);
  console.log(`TEMPLATES back homeVisible=${home}`);
  if (!home) failures.push("templates back: welcome home not restored");
  await shot(page, "17-templates-back-home.png");
  expect(failures, failures.join("\n")).toEqual([]);
});

test("07 Recent projects empty state and back", async ({ page }) => {
  test.setTimeout(180000);
  const failures: string[] = [];
  await gotoWelcome(page, failures);
  await shot(page, "18-before-recent.png");
  await page.getByRole("button", { name: /Recent projects/ }).first().click();
  await page.waitForFunction(() => /No Recent Projects|Recent Projects \(\d+\)/.test(document.body.innerText), undefined, { timeout: 60000 })
    .catch(() => failures.push("recent: neither 'No Recent Projects' nor a count heading appeared"));
  await page.waitForTimeout(800);
  const emptyVisible = await page.getByText("No Recent Projects").first().isVisible().catch(() => false);
  console.log(`RECENT emptyVisible=${emptyVisible} url=${page.url()}`);
  await shot(page, "19-recent-projects.png");
  await inventory(page, "19-recent-projects");
  await logPresence(page, "19-recent-projects");
  const back = page.getByRole("button", { name: /Back/ }).first();
  if (await back.isVisible().catch(() => false)) await back.click();
  else failures.push("recent back: Back button not visible");
  await page.waitForTimeout(1000);
  const home = await page.getByRole("button", { name: /Create Horizontal project/ }).first().isVisible().catch(() => false);
  console.log(`RECENT back homeVisible=${home}`);
  if (!home) failures.push("recent back: welcome home not restored");
  await shot(page, "20-recent-back-home.png");
  expect(failures, failures.join("\n")).toEqual([]);
});

test("08 Skip on startup switch flips and persists across reload", async ({ page }) => {
  test.setTimeout(180000);
  const failures: string[] = [];
  await gotoWelcome(page, failures);
  await shot(page, "21-before-skip-switch.png");
  const sw = page.getByRole("switch").first();
  const before = await sw.getAttribute("aria-checked").catch(() => null);
  console.log(`SKIP switch before=${before}`);
  await sw.click();
  // The switch must stay mounted after toggling on (it applies on startup,
  // not mid-session); polling avoids reading a detached element as null.
  await expect(sw).toHaveAttribute("aria-checked", "true", { timeout: 10000 }).catch(() => undefined);
  const after = await sw.getAttribute("aria-checked").catch(() => null);
  console.log(`SKIP switch after=${after}`);
  if (before === after) failures.push(`skip switch: aria-checked did not flip (before=${before} after=${after})`);
  const persisted = await page.evaluate(() => {
    try { return JSON.parse(localStorage.getItem("openreel-ui-preferences") || "{}")?.state?.skipWelcomeScreen ?? null; } catch { return null; }
  }).catch(() => null);
  console.log(`SKIP persisted=${persisted}`);
  if (persisted !== true) failures.push(`skip switch: not persisted to openreel-ui-preferences (value=${persisted})`);
  await shot(page, "22-skip-switch-after-toggle.png");
  await page.goto("/");
  await page.waitForTimeout(2500);
  const welcomeAgain = await page.getByRole("button", { name: /Create Horizontal project/ }).first().isVisible().catch(() => false);
  const info = await hookInfo(page);
  console.log(`SKIP reload welcomeAgain=${welcomeAgain} url=${page.url()} hook=${JSON.stringify(info)}`);
  // Wait for the editor to settle before the full-page shot: screenshotting
  // the loading spinner fullPage hung this test for its full 180s timeout.
  await page.locator('canvas[aria-label^="Program frame"]').first().waitFor({ state: "visible", timeout: 60000 }).catch(() => undefined);
  await shot(page, "23-skip-switch-after-reload.png");
  if (welcomeAgain && after === "true") failures.push("skip switch: still on welcome after reload with switch ON");
  expect(failures, failures.join("\n")).toEqual([]);
});

test("09 Esc hint skips welcome to editor", async ({ page }) => {
  test.setTimeout(240000);
  const failures: string[] = [];
  await gotoWelcome(page, failures);
  await shot(page, "24-before-esc.png");
  const hint = await page.getByText(/to skip/).first().isVisible().catch(() => false);
  console.log(`ESC hintVisible=${hint}`);
  await page.keyboard.press("Escape");
  await page.waitForTimeout(1200);
  let canvasVis = await page.locator('canvas[aria-label^="Program frame"]').first().isVisible().catch(() => false);
  console.log(`ESC after1 canvas=${canvasVis}`);
  if (!canvasVis) {
    await page.keyboard.press("Escape");
    await page.waitForTimeout(1500);
    canvasVis = await page.locator('canvas[aria-label^="Program frame"]').first().isVisible().catch(() => false);
    console.log(`ESC after2 canvas=${canvasVis}`);
  }
  if (!canvasVis) await expectEditor(page, failures, "esc");
  await shot(page, "25-esc-after.png");
  expect(failures, failures.join("\n")).toEqual([]);
});

test("10 PathBand tiles if present (desktop onboarding)", async ({ page }) => {
  test.setTimeout(300000);
  const failures: string[] = [];
  await gotoWelcome(page, failures);
  await shot(page, "26-pathband-check.png");
  await inventory(page, "26-pathband-check");
  const hasTile = async (re: RegExp) => page.getByRole("button", { name: re }).first().isVisible().catch(() => false);
  const ai = await hasTile(/Edit with AI/);
  const learn = await hasTile(/Learn to edit/);
  const pro = await hasTile(/I already edit/);
  const agent = await hasTile(/Connect an agent/);
  const skipSetup = await hasTile(/Skip setup/);
  console.log(`PATHBAND present ai=${ai} learn=${learn} pro=${pro} agent=${agent} skipSetup=${skipSetup}`);
  if (!ai && !learn && !pro && !agent && !skipSetup) {
    console.log("PATHBAND NOT_PRESENT in this runtime (web preview; onboarding gate is desktop-only) — BLOCKED for web build, not marked failure");
    expect(failures, failures.join("\n")).toEqual([]);
    return;
  }
  const closeSurface = async () => {
    for (const re of [/Close dialog/, /^Close$/, /^Cancel$/, /^Done$/]) {
      const b = page.getByRole("button", { name: re }).first();
      if (await b.isVisible().catch(() => false)) { await b.click().catch(() => undefined); await page.waitForTimeout(700); return true; }
    }
    await page.keyboard.press("Escape");
    await page.waitForTimeout(700);
    return false;
  };
  if (ai) {
    await page.getByRole("button", { name: /Edit with AI/ }).first().click();
    await page.waitForTimeout(1500);
    await shot(page, "27-ai-sheet.png");
    await inventory(page, "27-ai-sheet");
    await closeSurface();
    await shot(page, "27-ai-sheet-after-close.png");
  }
  if (learn) {
    await page.getByRole("button", { name: /Learn to edit/ }).first().click();
    await page.waitForTimeout(1500);
    await shot(page, "28-learn-sheet.png");
    await inventory(page, "28-learn-sheet");
    await closeSurface();
    await shot(page, "28-learn-sheet-after-close.png");
  }
  if (pro) {
    await page.getByRole("button", { name: /I already edit/ }).first().click();
    await page.waitForTimeout(1000);
    const rowVis = await page.getByTestId("onboarding-pro-row").isVisible().catch(() => false);
    console.log(`PATHBAND proRowVisible=${rowVis}`);
    if (!rowVis) failures.push("pathband pro: inline pro row never appeared after clicking tile");
    await shot(page, "29-pro-row-open.png");
    await inventory(page, "29-pro-row-open");
    if (rowVis) {
      const chips = page.getByRole("radio");
      const cc = await chips.count().catch(() => 0);
      console.log(`PATHBAND pro chips(radio)=${cc} openProjectBtn=${await page.getByRole("button", { name: /Open project/ }).count()} importTimelineBtn=${await page.getByRole("button", { name: /Import timeline/ }).count()} customSeqBtn=${await page.getByRole("button", { name: /Custom sequence/ }).count()}`);
      if (cc > 1) {
        await chips.nth(1).click().catch(() => undefined);
        await page.waitForTimeout(600);
        await shot(page, "30-pro-row-after-chip.png");
      }
      const cs = page.getByRole("button", { name: /Custom sequence/ }).first();
      if (await cs.isVisible().catch(() => false)) {
        await cs.click();
        await page.waitForTimeout(1200);
        await shot(page, "31-custom-sequence-dialog.png");
        await inventory(page, "31-custom-sequence-dialog");
        await closeSurface();
        await shot(page, "31-custom-sequence-after-close.png");
      }
    }
  }
  if (agent) {
    await page.getByRole("button", { name: /Connect an agent/ }).first().click();
    await page.waitForTimeout(1500);
    await shot(page, "32-agent-sheet.png");
    await inventory(page, "32-agent-sheet");
    await closeSurface();
    await shot(page, "32-agent-sheet-after-close.png");
  }
  if (skipSetup) {
    const ss = page.getByRole("button", { name: /Skip setup/ }).first();
    if (await ss.isVisible().catch(() => false)) {
      await ss.click();
      await page.waitForTimeout(800);
      await shot(page, "33-after-skip-setup.png");
    }
  }
  expect(failures, failures.join("\n")).toEqual([]);
});
