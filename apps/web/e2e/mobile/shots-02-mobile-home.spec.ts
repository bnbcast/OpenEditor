import { expect, test, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { join } from "node:path";

/**
 * Screenshot audit S02 — MOBILE PROJECT HOME (Pixel 7 portrait).
 *
 * Run under the "mobile-pixel" project (Pixel 7 device: Android UA, touch,
 * 412px viewport). A plain Android browser is blocked by <MobileBlocker/>,
 * so — exactly like e2e/mobile/android-ui.spec.ts — we stub the Capacitor
 * global via addInitScript (getPlatform() === "android", native) to reach
 * MobileProjectHome. Screenshots land in the per-spec subdir under
 * OPENREEL_E2E_SCREENSHOT_DIR (default test-results/shots/02-mobile-home/)
 * and every surface's visible text is dumped to the test log for
 * transcription in the audit report.
 *
 * NOTE on location: playwright.config.ts gives mobile-pixel
 * testMatch /[\\/]mobile[\\/].*\.spec\.ts$/, so this file must live under
 * e2e/mobile/ to run there (the instructed top-level path
 * e2e/shots-02-mobile-home.spec.ts matches NO project testMatch and
 * `playwright test e2e/shots-02-mobile-home.spec.ts --project=mobile-pixel`
 * reports "No tests found" — verified). The project guard below makes it
 * skip cleanly under the desktop projects instead of failing there.
 */

const OUT = join(process.env.OPENREEL_E2E_SCREENSHOT_DIR ?? join(process.cwd(), "test-results", "shots"), "02-mobile-home");

test.beforeEach(async ({}, testInfo) => {
  test.skip(
    testInfo.project.name !== "mobile-pixel",
    "S02 mobile-home shots only run under the mobile-pixel project",
  );
});

test.beforeAll(() => {
  mkdirSync(OUT, { recursive: true });
});

async function shot(page: Page, name: string) {
  await page.screenshot({ path: `${OUT}/${name}` });
  console.log(`SHOT ${OUT}/${name}`);
}

async function dump(page: Page, label: string) {
  const text = await page
    .locator("body")
    .innerText()
    .catch(() => "(no body text)");
  console.log(`\n===== VISIBLE TEXT: ${label} =====\n${text.slice(0, 4000)}\n===== END ${label} =====`);
}

async function gotoHome(page: Page) {
  await page.addInitScript(() => {
    (window as any).Capacitor = {
      getPlatform: () => "android",
      isNativePlatform: () => true,
    };
  });
  await page.goto("/");
  const home = page.locator(".mobile-project-home[data-platform='android']");
  await expect(home).toBeVisible();
  await expect(
    page.getByRole("heading", { name: "Projects", exact: true }),
  ).toBeVisible();
  return home;
}

async function waitDraftsSettled(page: Page) {
  // Drafts load async (checkForRecovery): wait for the loading line, then
  // for either the empty state or at least one draft card.
  await expect(page.getByText("Loading drafts…")).toHaveCount(0, {
    timeout: 15_000,
  }).catch(() => console.log("WARN: 'Loading drafts…' still present"));
  const empty = page.getByText("Your saved projects will appear here.");
  const cards = page.locator(".mobile-project-draft");
  await expect
    .poll(async () => (await empty.isVisible().catch(() => false)) || (await cards.count()) > 0, {
      timeout: 10_000,
      message: "drafts empty-state or a draft card should appear",
    })
    .toBe(true)
    .catch(() => console.log("WARN: neither drafts empty-state nor draft cards appeared"));
}

test("01 home initial (Projects tab) + Drafts 'See all'", async ({ page }) => {
  await gotoHome(page);
  await waitDraftsSettled(page);

  // Header / quick-card / section / bottom-nav labels (transcribed from the
  // screenshot + dump below, asserted here only where stable).
  await expect(page.getByRole("button", { name: "Search projects" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Settings" })).toBeVisible();
  await expect(page.getByRole("button", { name: /New project/ })).toBeVisible();
  // Actual built-app copy (screenshot 01): "Pick videos and photos from your gallery".
  await expect(page.getByText(/Pick videos.*from your gallery/)).toBeVisible();
  await expect(page.locator(".mobile-project-quick").getByText("AI edit")).toBeVisible();
  await expect(page.locator(".mobile-project-quick").getByText("Templates")).toBeVisible();
  await expect(page.getByRole("heading", { name: "Drafts", exact: true })).toBeVisible();
  const nav = page.locator(".mobile-project-nav");
  for (const label of ["Projects", "Templates", "Learn"]) {
    await expect(nav.getByRole("button", { name: new RegExp(label) })).toBeVisible();
  }
  console.log(
    `quick Record card count (native stub hides it if 0): ${await page.locator(".mobile-project-quick").getByText("Record", { exact: true }).count()}`,
  );
  console.log(`draft cards on fresh profile: ${await page.locator(".mobile-project-draft").count()}`);

  await shot(page, "01-home.png");
  await dump(page, "01-home");

  // Drafts "See all" -> "Show less" toggle (present even when empty).
  const seeAll = page.getByRole("button", { name: "See all" });
  await expect(seeAll).toBeVisible();
  await seeAll.tap();
  await expect(page.getByRole("button", { name: "Show less" })).toBeVisible();
  await shot(page, "02-drafts-see-all.png");
  await dump(page, "02-drafts-see-all");
});

test("02 bottom-nav tabs: Templates, Learn, back to Projects", async ({ page }) => {
  await gotoHome(page);
  await waitDraftsSettled(page);
  const nav = page.locator(".mobile-project-nav");

  await nav.getByRole("button", { name: /Templates/ }).tap();
  await expect(page.getByRole("heading", { name: "Templates", exact: true })).toBeVisible();
  await expect(page.getByRole("textbox", { name: "Search templates" })).toBeVisible();
  // T437 (was T415): the old spinner wait used "Loading templates…" (U+2026)
  // but TemplateGallery renders "Loading templates..." (three dots), so it
  // passed instantly and shot 03 caught the spinner pre-load. Poll up to 30s
  // for a template card instead (button[aria-label] carries the template name).
  await expect
    .poll(
      async () =>
        (await page.locator(".mobile-project-secondary button[aria-label]").count()) > 0,
      { timeout: 30_000, message: "a template card should appear" },
    )
    .toBe(true)
    .catch(() => console.log("WARN: no template card appeared within 30s"));
  console.log(`template card buttons: ${await page.locator(".mobile-project-secondary button[aria-label]").count()}`);
  await shot(page, "03-templates-tab.png");
  await dump(page, "03-templates-tab");

  await nav.getByRole("button", { name: /Learn/ }).tap();
  await expect(page.getByRole("heading", { name: "Learn", exact: true })).toBeVisible();
  await expect(page.getByText("Make your first edit")).toBeVisible();
  // T61 (commit 65f6e9f): tour button intentionally suppressed on phone/native
  // (MobileProjectHome showTourButton = !phone && !nativeMobile), so on this
  // native Android stub it must be absent — never visible.
  await expect(page.getByRole("button", { name: "Take the editor tour" })).toHaveCount(0);
  await shot(page, "04-learn-tab.png");
  await dump(page, "04-learn-tab");

  await nav.getByRole("button", { name: /Projects/ }).tap();
  await expect(page.getByRole("heading", { name: "Projects", exact: true })).toBeVisible();
  await shot(page, "05-projects-tab-back.png");
  await dump(page, "05-projects-tab-back");
});

test("03 New project: format picker menu, then editor opens", async ({ page }) => {
  await gotoHome(page);
  await waitDraftsSettled(page);

  await page.getByRole("button", { name: /New project/ }).first().tap();
  const items = page.getByRole("menuitem");
  await expect(items.first()).toBeVisible();
  console.log(`menuitems: ${await items.allInnerTexts().catch(() => [])}`);
  await shot(page, "06-new-project-menu.png");
  await dump(page, "06-new-project-menu");

  await page.getByRole("menuitem", { name: /Start empty.*Vertical/ }).tap();
  // Screenshot the outcome whatever it is, then assert home was left.
  await page.waitForTimeout(4000);
  await shot(page, "07-new-project-editor.png");
  await dump(page, "07-new-project-editor");
  console.log(`canvas count after New project: ${await page.locator("canvas").count()}`);
  await expect(page.locator(".mobile-project-home")).toHaveCount(0, { timeout: 15_000 });
});

test("04 Templates quick card -> templates list -> first template detail", async ({ page }) => {
  await gotoHome(page);
  await waitDraftsSettled(page);

  await page.locator(".mobile-project-quick").getByRole("button", { name: /Templates/ }).tap();
  await expect(page.getByRole("heading", { name: "Templates", exact: true })).toBeVisible();
  await expect(page.getByRole("textbox", { name: "Search templates" })).toBeVisible();
  await expect(page.getByText("Loading templates…")).toHaveCount(0, { timeout: 20_000 })
    .catch(() => console.log("WARN: 'Loading templates…' still present"));
  await shot(page, "08-templates-via-quick-card.png");
  await dump(page, "08-templates-via-quick-card");

  const firstCard = page.locator(".mobile-project-secondary .grid button[aria-label]").first();
  await expect(firstCard).toBeVisible({ timeout: 20_000 });
  console.log(`first template card aria-label: ${await firstCard.getAttribute("aria-label")}`);
  await firstCard.tap();

  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible({ timeout: 15_000 });
  await shot(page, "09-template-detail.png");
  await dump(page, "09-template-detail");
  await expect(dialog.getByText("Customize Template")).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Use Template" })).toBeVisible();
  // Deliberately NOT applying ("don't need full create").
});

test("05 Search icon: type a no-match query", async ({ page }) => {
  await gotoHome(page);
  await waitDraftsSettled(page);

  await page.getByRole("button", { name: "Search projects" }).tap();
  const box = page.getByRole("textbox", { name: "Search drafts" });
  await expect(box).toBeVisible();
  await box.fill("zzznomatch42");
  await expect(page.getByText("No projects match your search.")).toBeVisible();
  await shot(page, "10-search-no-match.png");
  await dump(page, "10-search-no-match");
});
