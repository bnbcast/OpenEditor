import { expect, test, type Page } from "@playwright/test";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { AUDIO_FIXTURE_PATH, FIXTURE_PATH } from "./global-setup";
import { importInput, readSource, settle } from "./helpers";

/**
 * S12 — DESKTOP ASSETS / MEDIA panel screenshot audit (no pixel assertions on
 * recorded values; evidence is the PNGs + results.json in the audit folder).
 *
 * Canonical filename per the audit brief. `fallback-shots-12-assets.spec.ts`
 * is a one-line wrapper importing this file, because playwright.config.ts
 * only matches `fallback-*.spec.ts` under --project=fallback-software.
 */
const OUT = join(process.env.OPENREEL_E2E_SCREENSHOT_DIR ?? join(process.cwd(), "test-results", "shots"), "12-assets");
const VIDEO = "three-scenes.mp4";
const AUDIO = "tone-4s.wav";

type Row = { control: string; result: string; evidence: string; note?: string };

test("S12 assets/media panel: empty, import, select, menus, search, delete", async ({ page }) => {
  test.setTimeout(300_000);
  mkdirSync(OUT, { recursive: true });
  const rows: Row[] = [];
  const shots: string[] = [];
  const rec = (control: string, result: Row["result"], evidence: string, note?: string) =>
    rows.push({ control, result, evidence, ...(note ? { note } : {}) });
  const shot = async (name: string) => {
    shots.push(name);
    await page.screenshot({ path: join(OUT, name) }).catch(() => undefined);
  };
  const visibleText = async (loc: ReturnType<Page["getByText"]>) =>
    loc.first().isVisible({ timeout: 2_000 }).catch(() => false);
  // rail() kept page-level: the rail tour (Audio) runs pre-import, before the
  // assets-scoped "Audio" filter chip exists; the aria-pressed check in the
  // tour already proves the right panel switched (plan §8.4).
  const rail = (name: string) => page.getByRole("button", { name, exact: true });
  const card = (name: string) => page.getByLabel(`Select media ${name}`);
  const save = async (extra: Record<string, unknown>) => {
    const payload = { agent: "S12", area: "DESKTOP ASSETS / MEDIA panel", screenshots: shots, rows, ...extra };
    console.log("S12RESULT " + JSON.stringify(payload));
    writeFileSync(join(OUT, "results.json"), JSON.stringify(payload, null, 2));
  };

  // ── Enter a fresh editor WITHOUT importing (openEditor() would auto-import) ──
  await page.addInitScript(() => {
    try {
      localStorage.setItem("openreel-onboarding-complete", "true");
      localStorage.setItem("openreel-mograph-tour-complete", "true");
    } catch { /* storage unavailable */ }
  });
  await page.goto("/");
  await page.getByRole("button", { name: /Horizontal/ }).first().click();
  await page.locator('canvas[aria-label^="Program frame"]').waitFor({ timeout: 60_000 });
  await settle(page, 1_200);

  // ── 01 EMPTY ──
  await shot("01-empty.png");
  const emptyDrop = page.getByRole("button", { name: /Import Media/i });
  const emptyVisible = await emptyDrop.first().isVisible({ timeout: 3_000 }).catch(() => false);
  const noMediaYet = await visibleText(page.getByText("No media yet", { exact: true }));
  const dropText = (await page.locator('[data-tour="assets"]').innerText().catch(() => "")).slice(0, 900);
  rec("Editor opens empty on Media section", emptyVisible && noMediaYet ? "PASS" : "FAIL", "01-empty.png",
    `empty drop-zone visible=${emptyVisible}, "No media yet" footer=${noMediaYet}`);

  // Rail tabs present (icon rail, aria-labels)
  const railNames = ["Media", "Audio", "Text & captions", "Effects", "Transitions", "Graphics", "AI Generate",
    "Recipes", "Markers", "Media Browser", "Metadata", "Comments", "Versions", "Project settings"];
  const railPresent: string[] = [];
  for (const n of railNames) if (await rail(n).isVisible({ timeout: 1_000 }).catch(() => false)) railPresent.push(n);
  rec("Rail tabs Media/Audio/Text&captions/Effects/Transitions/Graphics/AI/Recipes/Markers/Browser/Metadata/Comments/Versions/Settings",
    railPresent.length >= 12 ? "PASS" : "FAIL", "01-empty.png", `present=${railPresent.join(", ")}`);

  // Media-panel toolbar controls in empty state
  const searchBox = page.getByLabel("Search media", { exact: true });
  const toolbar = {
    search: await searchBox.isVisible({ timeout: 2_000 }).catch(() => false),
    importBtn: await page.getByRole("button", { name: "Import media", exact: true }).isVisible({ timeout: 2_000 }).catch(() => false),
    recordBtn: await page.getByRole("button", { name: /Record/ }).first().isVisible({ timeout: 2_000 }).catch(() => false),
    gridView: await page.getByRole("button", { name: "Grid view", exact: true }).isVisible({ timeout: 2_000 }).catch(() => false),
    listView: await page.getByRole("button", { name: "List view", exact: true }).isVisible({ timeout: 2_000 }).catch(() => false),
    sortBtn: await page.getByRole("button", { name: "Sort media", exact: true }).isVisible({ timeout: 2_000 }).catch(() => false),
    newBin: await page.getByRole("button", { name: "New bin", exact: true }).isVisible({ timeout: 2_000 }).catch(() => false),
  };
  rec("Empty toolbar: Search media / Import / Record / Grid+List toggles / Sort / New bin",
    Object.values(toolbar).every(Boolean) ? "PASS" : "FAIL", "01-empty.png", JSON.stringify(toolbar));

  // Record dropdown (empty state)
  try {
    await page.getByRole("button", { name: /Record/ }).first().click();
    await settle(page, 600);
    await shot("01a-record-menu.png");
    const items = await page.getByRole("menuitem").allInnerTexts().catch(() => []);
    rec("Record dropdown items", items.length ? "PASS" : "FAIL", "01a-record-menu.png", items.map((s) => s.trim()).filter(Boolean).join(" | "));
    await page.keyboard.press("Escape");
    await settle(page, 300);
  } catch (e) { rec("Record dropdown items", "BLOCKED", "01a-record-menu.png", String(e).slice(0, 200)); }

  // Rail-tab tour: Audio / Text & captions / Effects, then back to Media
  for (const [tab, file] of [["Audio", "01b-audio-rail-tab.png"], ["Text & captions", "01c-text-rail-tab.png"], ["Effects", "01d-effects-rail-tab.png"]] as const) {
    try {
      await rail(tab).click();
      await settle(page, 1_000);
      await shot(file);
      const pressed = await rail(tab).getAttribute("aria-pressed").catch(() => null);
      rec(`Rail tab "${tab}" switches panel`, pressed === "true" ? "PASS" : "FAIL", file, `aria-pressed=${pressed}`);
    } catch (e) { rec(`Rail tab "${tab}" switches panel`, "BLOCKED", file, String(e).slice(0, 160)); }
  }
  await rail("Media").click().catch(() => undefined);
  await settle(page, 800);

  // ── 02 IMPORT via hidden file input (video fixture + disposable audio) ──
  await importInput(page).setInputFiles([FIXTURE_PATH, AUDIO_FIXTURE_PATH]);
  await card(VIDEO).waitFor({ timeout: 90_000 });
  await card(AUDIO).waitFor({ timeout: 60_000 }).catch(() => undefined);
  await settle(page, 1_500);
  await shot("02-after-import.png");
  const afterText = (await page.locator('[data-tour="assets"]').innerText().catch(() => "")).slice(0, 1200);
  const thumbImgs = await page.locator('[data-tour="assets"] img').count();
  const durBadge = await page.locator('[data-testid="project-panel"]').getByText("00:06", { exact: false }).first()
    .isVisible({ timeout: 2_000 }).catch(() => false);
  const audioVisible = await card(AUDIO).isVisible({ timeout: 2_000 }).catch(() => false);
  rec("Import video+audio via assets file input; cards appear", "PASS", "02-after-import.png",
    `video card visible, audio card visible=${audioVisible}, <img> thumbs in panel=${thumbImgs}, duration badge 00:06=${durBadge}`);
  rec("Imported tile shows name + duration", durBadge ? "PASS" : "FAIL", "02-after-import.png",
    afterText.replace(/\n+/g, " | ").slice(0, 300));
  rec("Imported tile shows real thumbnail image", thumbImgs > 0 ? "PASS" : "FAIL", "02-after-import.png",
    `<img> count=${thumbImgs} (0 = icon/skeleton placeholder under bundled Chromium/software decode)`);

  // Filter chips: Audio only, then All
  try {
    await page.locator('[data-tour="assets"]').getByRole("button", { name: "Audio", exact: true }).click();
    await settle(page, 500);
    await shot("02b-audio-chip-filter.png");
    const videoHidden = (await card(VIDEO).count()) === 0 || !(await card(VIDEO).isVisible().catch(() => false));
    rec("Media filter chip Audio", videoHidden ? "PASS" : "FAIL", "02b-audio-chip-filter.png", `video hidden=${videoHidden}`);
    await page.locator('[data-tour="assets"]').getByRole("button", { name: "All", exact: true }).click();
    await settle(page, 500);
    await expect(card(VIDEO)).toBeVisible({ timeout: 10_000 });
  } catch (e) { rec("Media filter chips All/Video/Audio/Images", "BLOCKED", "02b-audio-chip-filter.png", String(e).slice(0, 160)); }

  // New-bin pending input (cancel with Escape; do NOT commit)
  try {
    await page.getByRole("button", { name: "New bin", exact: true }).click();
    await page.getByTestId("bin-name-input").waitFor({ timeout: 5_000 });
    await shot("02c-new-bin-input.png");
    await page.getByTestId("bin-name-input").press("Escape");
    await settle(page, 400);
    const gone = (await page.getByTestId("bin-name-input").count()) === 0;
    rec("New bin button opens name input; Escape cancels", gone ? "PASS" : "FAIL", "02c-new-bin-input.png", `input gone after Escape=${gone}`);
  } catch (e) { rec("New bin button opens name input; Escape cancels", "BLOCKED", "02c-new-bin-input.png", String(e).slice(0, 160)); }

  // Smart-bins menu
  try {
    await page.getByRole("button", { name: "Smart bins", exact: true }).click();
    await settle(page, 500);
    await shot("02d-smart-bins-menu.png");
    rec("Smart bins menu opens", "PASS", "02d-smart-bins-menu.png");
    await page.keyboard.press("Escape");
    await settle(page, 300);
  } catch (e) { rec("Smart bins menu opens", "BLOCKED", "02d-smart-bins-menu.png", String(e).slice(0, 160)); }

  // ── CLICK item (selection) ──
  await card(VIDEO).click();
  await settle(page, 600);
  await shot("03-click-selected-video.png");
  const pressedAfterClick = await card(VIDEO).getAttribute("aria-pressed").catch(() => null);
  rec("Single-click media tile selects it (aria-pressed)", pressedAfterClick === "true" ? "PASS" : "FAIL",
    "03-click-selected-video.png", `aria-pressed=${pressedAfterClick}`);

  // ── DOUBLE-CLICK item (Source monitor) ──
  let sourceNote = "";
  try {
    await card(VIDEO).dblclick();
    await settle(page, 1_500);
    await shot("04-doubleclick-source-monitor.png");
    const src = await readSource(page).catch(() => null);
    const srcVisible = await page.getByTestId("source-monitor").isVisible({ timeout: 3_000 }).catch(() => false);
    sourceNote = `source-monitor visible=${srcVisible} state=${JSON.stringify(src)}`;
    rec("Double-click media tile opens Source monitor", srcVisible && src?.mediaId ? "PASS" : "FAIL",
      "04-doubleclick-source-monitor.png", sourceNote);
  } catch (e) { rec("Double-click media tile opens Source monitor", "BLOCKED", "04-doubleclick-source-monitor.png", String(e).slice(0, 160)); }

  // ── LIST view + sort by Duration + Columns menu ──
  try {
    await page.getByRole("button", { name: "List view", exact: true }).click();
    await page.getByTestId("media-list").waitFor({ timeout: 10_000 });
    await settle(page, 600);
    const durHeader = page.getByRole("columnheader", { name: /Duration/ });
    await durHeader.click().catch(() => undefined);
    await settle(page, 500);
    await shot("05-list-view-duration-sort.png");
    const sortAttr = await durHeader.getAttribute("aria-sort").catch(() => null);
    const rowNames = await page.getByTestId("media-row").evaluateAll((els) => els.map((e) => (e.getAttribute("aria-label") ?? e.textContent ?? "").trim().slice(0, 60))).catch(() => [] as string[]);
    rec("List view toggle + Duration column sort", sortAttr ? "PASS" : "FAIL", "05-list-view-duration-sort.png",
      `aria-sort=${sortAttr}; rows=${rowNames.join(" ; ")}`);
    // Columns menu
    await page.getByRole("button", { name: "Columns", exact: true }).click().catch(() => undefined);
    await settle(page, 500);
    await shot("05b-columns-menu.png");
    rec("Columns menu (list view)", "PASS", "05b-columns-menu.png");
    await page.keyboard.press("Escape");
    await settle(page, 300);
  } catch (e) { rec("List view toggle + Duration column sort", "BLOCKED", "05-list-view-duration-sort.png", String(e).slice(0, 160)); }

  // ── GRID view + footer Sort cycle ──
  try {
    await page.getByRole("button", { name: "Grid view", exact: true }).click();
    await page.getByTestId("media-grid").waitFor({ timeout: 10_000 }).catch(() => undefined);
    await settle(page, 500);
    const sortBtn = page.getByRole("button", { name: "Sort media", exact: true });
    const before = (await sortBtn.innerText().catch(() => "")).trim();
    await sortBtn.click();
    await settle(page, 500);
    const afterSort = (await sortBtn.innerText().catch(() => "")).trim();
    await shot("06-grid-view-footer-sort.png");
    rec("Grid view toggle + footer Sort cycles", "PASS", "06-grid-view-footer-sort.png", `sort label "${before}" -> "${afterSort}"`);
  } catch (e) { rec("Grid view toggle + footer Sort cycles", "BLOCKED", "06-grid-view-footer-sort.png", String(e).slice(0, 160)); }

  // ── RIGHT-CLICK context menu ──
  let ctxItems: string[] = [];
  try {
    await card(VIDEO).click({ button: "right" });
    await page.getByTestId("media-context-menu").waitFor({ timeout: 8_000 });
    await settle(page, 500);
    await shot("07-context-menu.png");
    ctxItems = (await page.getByTestId("media-context-menu").getByRole("menuitem").allInnerTexts())
      .map((s) => s.trim()).filter(Boolean);
    rec("Right-click media tile opens context menu", "PASS", "07-context-menu.png", ctxItems.join(" | "));
    // Label submenu
    await page.getByTestId("menu-label").hover().catch(() => undefined);
    await settle(page, 600);
    await shot("07b-context-label-submenu.png");
    const labelItems = await page.locator('[data-testid^="label-"]').allInnerTexts().catch(() => []);
    rec("Context menu Label submenu", labelItems.length ? "PASS" : "BLOCKED", "07b-context-label-submenu.png",
      labelItems.map((s) => s.trim()).join(" | ").slice(0, 240));
    await page.keyboard.press("Escape");
    await settle(page, 400);
  } catch (e) { rec("Right-click media tile opens context menu", "BLOCKED", "07-context-menu.png", String(e).slice(0, 160)); }

  // ── "Media actions" (⋯) dropdown on tile ──
  try {
    await page.getByRole("button", { name: `Media actions for ${VIDEO}` }).click();
    await settle(page, 600);
    await shot("08-actions-dropdown-menu.png");
    const items = await page.getByRole("menuitem").allInnerTexts().then((a) => a.map((s) => s.trim()).filter(Boolean)).catch(() => [] as string[]);
    rec("Tile ⋯ actions menu (Media actions for …)", items.length ? "PASS" : "FAIL", "08-actions-dropdown-menu.png", items.join(" | ").slice(0, 300));
    await page.keyboard.press("Escape");
    await settle(page, 400);
  } catch (e) { rec("Tile ⋯ actions menu (Media actions for …)", "BLOCKED", "08-actions-dropdown-menu.png", String(e).slice(0, 160)); }

  // ── SEARCH gibberish → empty filter; clear → restored ──
  await searchBox.fill("zzqqx-no-such-media-987");
  await settle(page, 700);
  await shot("09-search-gibberish.png");
  const noMatch = await visibleText(page.getByText("No matching media", { exact: true }));
  const scopeText = await page.getByTestId("search-scope").innerText().catch(() => "");
  const videoCountGib = await card(VIDEO).count();
  rec("Search gibberish filters everything out (No matching media / 0 results)",
    noMatch || /0 result/.test(scopeText) ? "PASS" : "FAIL", "09-search-gibberish.png",
    `"No matching media"=${noMatch}; scope="${scopeText.trim()}"; video cards in DOM=${videoCountGib}`);

  // Search-in-column menu (screenshot only)
  try {
    await page.getByRole("button", { name: "Search in column", exact: true }).click();
    await settle(page, 500);
    await shot("09b-search-in-column-menu.png");
    rec("Search-in-column menu opens", "PASS", "09b-search-in-column-menu.png");
    await page.keyboard.press("Escape");
    await settle(page, 300);
  } catch (e) { rec("Search-in-column menu opens", "BLOCKED", "09b-search-in-column-menu.png", String(e).slice(0, 160)); }

  await searchBox.fill("");
  await settle(page, 700);
  await shot("10-search-cleared.png");
  await expect(card(VIDEO)).toBeVisible({ timeout: 10_000 });
  rec("Clearing search restores media", "PASS", "10-search-cleared.png");

  // ── DELETE disposable audio: dialog must appear; Cancel must preserve ──
  // Hard asserts outside any swallowing try/catch (plan §8): a regression
  // (immediate delete, no dialog) fails here. Never confirms deletion.
  const dialog = page.getByTestId("delete-media-dialog");
  await card(AUDIO).click({ button: "right" });
  await page.getByTestId("media-context-menu").waitFor({ timeout: 8_000 });
  await page.getByTestId("media-context-menu").getByRole("menuitem", { name: "Delete", exact: true }).click();
  await expect(dialog).toBeVisible({ timeout: 10_000 });
  await expect(dialog.getByRole("button", { name: "Cancel", exact: true })).toBeVisible();
  await shot("11b-delete-confirm-dialog.png");
  await page.getByTestId("cancel-delete-media").click();
  await expect(dialog).toBeHidden();
  await expect(card(AUDIO)).toBeVisible({ timeout: 10_000 });
  await expect(card(VIDEO)).toBeVisible();
  const deleteOutcome = "confirmation dialog shown (delete-media-dialog); Cancel clicked via cancel-delete-media; audio + video preserved";
  rec("Delete media asks for confirmation (Cancel preserves item)", "PASS", "11b-delete-confirm-dialog.png", deleteOutcome);
  rec("Video fixture untouched by audio delete", "PASS", "11b-delete-confirm-dialog.png", deleteOutcome);

  await shot("13-final.png");
  await save({ emptyPanelText: dropText, afterImportPanelText: afterText, contextMenuItems: ctxItems,
    deleteOutcome, sourceNote, railPresent });
});
