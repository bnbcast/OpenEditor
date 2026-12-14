import { expect, test, type Page } from "@playwright/test";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

// Screenshot verification for the Settings dialog (agent S18).
// Opens the real app at 1600x900, reaches Settings through the File menu as presented,
// visits every tab the UI presents, exercises language + one reversible toggle,
// records (but never clicks) the destructive render-cache buttons, closes via X,
// and screenshots the editor afterwards. Theme is checked inside Settings first;
// if absent there, the app's Project-settings theme control is exercised instead.

const SHOT_DIR =
  process.env.SHOT_DIR ??
  join(process.env.OPENREEL_E2E_SCREENSHOT_DIR ?? join(process.cwd(), "test-results", "shots"), "18-settings");

const report: Record<string, unknown> = {
  area: "Settings dialog — every tab",
  viewport: "1600x900",
  openedVia: "File menu > Settings & API keys… (no gear/settings button is presented in the editor toolbar)",
  tabs: [] as unknown[],
  pageErrors: [] as string[],
  consoleErrors: [] as string[],
};

function saveReport() {
  mkdirSync(SHOT_DIR, { recursive: true });
  writeFileSync(join(SHOT_DIR, "settings-transcription.json"), JSON.stringify(report, null, 2), "utf8");
}

async function shot(page: Page, file: string) {
  mkdirSync(SHOT_DIR, { recursive: true });
  await page.screenshot({ path: join(SHOT_DIR, file) });
  if (!Array.isArray(report.screenshots)) report.screenshots = [];
  (report.screenshots as string[]).push(file);
  saveReport();
}

interface ControlInfo {
  tag: string;
  role: string | null;
  name: string;
  text: string;
  checked: string | null;
  pressed: string | null;
  disabled: boolean;
  type: string | null;
  placeholder: string | null;
}

async function collectDialog(page: Page): Promise<{ text: string; headings: string[]; controls: ControlInfo[] }> {
  return page.evaluate(() => {
    const dialog = document.querySelector('[role="dialog"]');
    if (!dialog) return { text: "", headings: [] as string[], controls: [] as ControlInfo[] };
    const controls = Array.from(
      dialog.querySelectorAll('button, [role="switch"], [role="combobox"], [role="tab"], input, select, [role="checkbox"], [role="radio"], a[href]'),
    ).map((el) => {
      const e = el as HTMLElement;
      const name =
        e.getAttribute("aria-label") ??
        e.getAttribute("aria-labelledby") ??
        ((e as HTMLInputElement).labels?.[0]?.textContent?.trim() ?? "") ??
        "";
      return {
        tag: e.tagName.toLowerCase(),
        role: e.getAttribute("role"),
        name: name.trim().slice(0, 120),
        text: (e.innerText ?? e.textContent ?? "").trim().replace(/\s+/g, " ").slice(0, 160),
        checked: e.getAttribute("aria-checked"),
        pressed: e.getAttribute("aria-pressed"),
        disabled: (e as HTMLButtonElement).disabled ?? e.getAttribute("aria-disabled") === "true",
        type: e.getAttribute("type"),
        placeholder: e.getAttribute("placeholder"),
      };
    });
    return {
      text: (dialog as HTMLElement).innerText ?? "",
      headings: Array.from(dialog.querySelectorAll("h1,h2,h3,h4")).map((h) => (h.textContent ?? "").trim()).filter(Boolean),
      controls,
    };
  });
}

async function scrollMetrics(page: Page): Promise<{ scrollHeight: number; clientHeight: number; scrollTop: number }> {
  return page.evaluate(() => {
    const dialog = document.querySelector('[role="dialog"]');
    if (!dialog) return { scrollHeight: 0, clientHeight: 0, scrollTop: 0 };
    const candidates = Array.from(dialog.querySelectorAll("*")).filter((el) => {
      const e = el as HTMLElement;
      return e.scrollHeight > e.clientHeight + 10 && (e.clientHeight > 100);
    });
    const el = (candidates[0] as HTMLElement | undefined) ?? (dialog as HTMLElement);
    return { scrollHeight: el.scrollHeight, clientHeight: el.clientHeight, scrollTop: el.scrollTop };
  });
}

async function scrollDialog(page: Page, where: "top" | "middle" | "bottom") {
  await page.evaluate((w) => {
    const dialog = document.querySelector('[role="dialog"]');
    if (!dialog) return;
    const candidates = Array.from(dialog.querySelectorAll("*")).filter((el) => {
      const e = el as HTMLElement;
      return e.scrollHeight > e.clientHeight + 10 && e.clientHeight > 100;
    });
    const el = candidates[0] as HTMLElement | undefined;
    if (!el) return;
    el.scrollTop = w === "top" ? 0 : w === "middle" ? Math.round((el.scrollHeight - el.clientHeight) / 2) : el.scrollHeight;
  }, where);
  await page.waitForTimeout(450);
}

async function settingsState(page: Page) {
  return page.evaluate(() => {
    const w = window as unknown as {
      __openreelE2E?: { settings?: { getState(): Record<string, unknown> } };
      __openreelI18n?: { getPreference(): string; getLocale?: () => string };
    };
    const s = w.__openreelE2E?.settings?.getState() as Record<string, unknown> | undefined;
    return s
      ? {
          autoSave: s.autoSave,
          autoSaveInterval: s.autoSaveInterval,
          language: s.language,
          settingsTab: s.settingsTab,
          settingsOpen: s.settingsOpen,
          agentDryRun: s.agentDryRun,
          agentAutoConfirm: s.agentAutoConfirm,
          agentFrameImages: s.agentFrameImages,
          defaultAggregator: s.defaultAggregator,
          defaultTtsProvider: s.defaultTtsProvider,
          defaultLlmProvider: s.defaultLlmProvider,
          defaultAudioChannels: s.defaultAudioChannels,
          mcpAutoAllowTrustedLocal: s.mcpAutoAllowTrustedLocal,
        }
      : null;
  });
}

test("S18 settings dialog: every presented tab, language, toggle, danger presence, close", async ({ page }) => {
  test.setTimeout(300_000);
  await page.setViewportSize({ width: 1600, height: 900 });
  mkdirSync(SHOT_DIR, { recursive: true });
  page.on("pageerror", (e) => (report.pageErrors as string[]).push(e.message.slice(0, 300)));
  page.on("console", (m) => {
    if (m.type() === "error") (report.consoleErrors as string[]).push(m.text().slice(0, 300));
  });

  await page.addInitScript(() => {
    try {
      localStorage.setItem("openreel-onboarding-complete", "true");
      localStorage.setItem("openreel-mograph-tour-complete", "true");
    } catch { /* storage unavailable */ }
  });

  await page.goto("/");
  await page.getByRole("button", { name: /Horizontal/ }).click();
  await page.locator('canvas[aria-label^="Program frame"]').waitFor({ timeout: 60_000 });
  await page.waitForTimeout(800);
  await shot(page, "00-editor-before.png");

  // Reach Settings exactly as the UI presents it: File menu.
  await page.getByText("File", { exact: true }).first().click();
  await expect(page.getByRole("menuitem", { name: /Settings & API keys/ })).toBeVisible();
  await shot(page, "00-file-menu.png");
  await page.getByRole("menuitem", { name: /Settings & API keys/ }).click();

  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText("Settings");
  await page.waitForTimeout(700);

  const tabLocators = dialog.getByRole("tab");
  const tabNames = (await tabLocators.allInnerTexts()).map((t) => t.trim().replace(/\s+/g, " ")).filter(Boolean);
  report.tabListAsPresented = tabNames;
  report.settingsStateOnOpen = await settingsState(page);
  await shot(page, "01-settings.png");

  const slug = (s: string) =>
    s.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "tab";

  const danger: Record<string, unknown> = {};
  const tabRecords: Record<string, unknown>[] = [];

  for (let i = 0; i < tabNames.length; i++) {
    const name = tabNames[i];
    await dialog.getByRole("tab", { name: new RegExp(name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")) }).click();
    await page.waitForTimeout(700);
    await scrollDialog(page, "top");
    const rec: Record<string, unknown> = { tab: name, index: i + 1 };
    const collected = await collectDialog(page);
    rec.headings = collected.headings;
    rec.controls = collected.controls;
    rec.text = collected.text;
    rec.scroll = await scrollMetrics(page);
    rec.state = await settingsState(page);
    const base = `${String(i + 1).padStart(2, "0")}-${slug(name)}`;
    await shot(page, `${base}.png`);
    rec.screenshotTop = `${base}.png`;

    const m = rec.scroll as { scrollHeight: number; clientHeight: number };
    if (m.scrollHeight > m.clientHeight + 40) {
      if (name === tabNames[0]) {
        await scrollDialog(page, "middle");
        await shot(page, `${base}-middle.png`);
        rec.screenshotMiddle = `${base}-middle.png`;
      }
      await scrollDialog(page, "bottom");
      const collectedBottom = await collectDialog(page);
      rec.controlsAtBottom = collectedBottom.controls;
      rec.textAtBottom = collectedBottom.text;
      await shot(page, `${base}-bottom.png`);
      rec.screenshotBottom = `${base}-bottom.png`;
      await scrollDialog(page, "top");
    }

    if (/render cache/i.test(name)) {
      // Danger zone: presence only. These buttons are NEVER clicked in this spec.
      const deleteButtons = await dialog.getByRole("button", { name: /Delete .*render files/i }).allInnerTexts();
      danger.renderCacheDeleteButtons = deleteButtons.map((t) => t.trim()).filter(Boolean);
      danger.renderCacheDeleteClicked = false;
      rec.dangerButtonsPresenceOnly = danger.renderCacheDeleteButtons;
      expect(danger.renderCacheDeleteButtons as string[], "render-cache delete button(s) present").not.toHaveLength(0);
    }
    if (/api keys/i.test(name)) {
      rec.hasSetUpMasterPassword = /Set Up Master Password/i.test(collected.text);
      rec.hasDeleteKeyButton = collected.controls.some((c) => /delete key/i.test(`${c.name} ${c.text}`));
    }
    tabRecords.push(rec);
    (report.tabs as unknown[]).push(rec);
    saveReport();
  }

  // Theme inside Settings?
  await dialog.getByRole("tab", { name: /General/ }).click();
  await page.waitForTimeout(500);
  await scrollDialog(page, "top");
  const generalText = (await collectDialog(page)).text;
  const themeInSettings = /\b(theme|light mode|dark mode)\b/i.test(generalText);
  report.themeInSettings = { present: themeInSettings, note: themeInSettings ? "see controls transcription" : "No theme/light/dark control in the Settings dialog text or controls (checked General; also absent from all tab transcriptions above)." };
  const allTabText = tabRecords.map((r) => String(r.text ?? "")).join("\n");
  report.themeInSettings.anyTabMention = /\b(theme|light mode|dark mode)\b/i.test(allTabText);
  saveReport();

  // ── Language selector (General tab, first control group) ──
  const langTriggerInitial = dialog.getByRole("combobox", { name: /Language|Langue/ }).first();
  report.language = {
    triggerTextBefore: (await langTriggerInitial.innerText().catch(() => "")).trim(),
  };
  await langTriggerInitial.click();
  await page.waitForTimeout(600);
  const optionsFr = (await page.locator('[role="option"]').allInnerTexts()).map((t) => t.trim()).filter(Boolean);
  (report.language as Record<string, unknown>).optionsAsPresented = optionsFr;
  await shot(page, "05-language-dropdown.png");
  await page.getByRole("option", { name: "Français", exact: true }).click();
  await page.waitForTimeout(900);
  await expect(dialog).toContainText("Paramètres", { timeout: 15_000 });
  (report.language as Record<string, unknown>).afterSelectFr = {
    dialogTitleText: (await dialog.locator("h2").first().innerText().catch(() => "")).trim(),
    triggerText: (await dialog.getByRole("combobox", { name: /Langue|Language/ }).first().innerText().catch(() => "")).trim(),
  };
  await shot(page, "06-language-french.png");

  // Revert to English through the same selector (label is now French).
  try {
    await dialog.getByRole("combobox", { name: /Langue|Language/ }).first().click();
    await page.waitForTimeout(500);
    (report.language as Record<string, unknown>).optionsInFrenchUI =
      (await page.locator('[role="option"]').allInnerTexts()).map((t) => t.trim()).filter(Boolean);
    await shot(page, "06b-language-dropdown-french.png");
    await page.getByRole("option", { name: "English", exact: true }).click();
    await page.waitForTimeout(800);
  } catch (err) {
    (report.language as Record<string, unknown>).revertViaUIError = String(err).slice(0, 400);
    await page.evaluate(() => {
      (window as unknown as { __openreelI18n: { setPreference(p: string): void } }).__openreelI18n.setPreference("en");
    });
    await page.waitForTimeout(800);
  }
  await expect(dialog).toContainText("Settings", { timeout: 15_000 });
  (report.language as Record<string, unknown>).revertedTriggerText = (
    await dialog.getByRole("combobox", { name: /Language|Langue/ }).first().innerText().catch(() => "")
  ).trim();
  await shot(page, "06c-language-reverted-english.png");

  // ── One reversible toggle: Auto-Save (General) ──
  await dialog.getByRole("tab", { name: /General/ }).click();
  await page.waitForTimeout(500);
  const autoSaveSwitch = dialog.getByRole("switch").first();
  await autoSaveSwitch.scrollIntoViewIfNeeded();
  await page.waitForTimeout(400);
  const before = await settingsState(page);
  const checkedBefore = await autoSaveSwitch.getAttribute("aria-checked");
  await autoSaveSwitch.click();
  await page.waitForTimeout(700);
  const afterFlip = await settingsState(page);
  const checkedAfter = await autoSaveSwitch.getAttribute("aria-checked");
  report.toggle = {
    control: "Enable auto-save switch (General tab, first role=switch there)",
    before,
    checkedBefore,
    afterFlip,
    checkedAfter,
  };
  await shot(page, "07-toggle-autosave-flipped.png");
  expect(afterFlip?.autoSave, "autoSave flipped by the switch click").toBe(!(before?.autoSave as boolean));

  await autoSaveSwitch.scrollIntoViewIfNeeded();
  await autoSaveSwitch.click();
  await page.waitForTimeout(700);
  const reverted = await settingsState(page);
  report.toggle.reverted = reverted;
  report.toggle.checkedAfterRevert = await autoSaveSwitch.getAttribute("aria-checked");
  await shot(page, "07b-toggle-autosave-reverted.png");
  expect(reverted?.autoSave, "autoSave restored by second click").toBe(before?.autoSave as boolean);

  report.dangerZone = danger;
  saveReport();

  // ── Close via X, editor intact ──
  await dialog.getByRole("button", { name: /^Close$/i }).click();
  await expect(dialog).toBeHidden({ timeout: 10_000 });
  await page.waitForTimeout(600);
  await expect(page.locator('canvas[aria-label^="Program frame"]')).toBeVisible();
  await shot(page, "09-settings-closed.png");

  // ── Theme toggle: not in Settings (recorded above). Exercise the app's presented
  // theme control (Project settings > Light/Dark/System), then revert to System. ──
  const theme: Record<string, unknown> = {};
  try {
    theme.dataThemeBefore = await page.locator("html").getAttribute("data-theme");
    await page.getByRole("button", { name: "Project settings", exact: true }).click();
    await page.waitForTimeout(700);
    await shot(page, "08-theme-project-settings.png");
    const target = theme.dataThemeBefore === "light" ? "Dark" : "Light";
    theme.switchedTo = target;
    await page.getByRole("button", { name: target, exact: true }).click();
    await page.waitForTimeout(800);
    theme.dataThemeAfterSwitch = await page.locator("html").getAttribute("data-theme");
    await shot(page, `08b-theme-switched-${target.toLowerCase()}.png`);
    await page.getByRole("button", { name: "System", exact: true }).click();
    await page.waitForTimeout(800);
    theme.dataThemeAfterRevertToSystem = await page.locator("html").getAttribute("data-theme");
    await shot(page, "08c-theme-reverted-system.png");
    await page.getByRole("navigation", { name: "Editor tools" }).getByRole("button", { name: "Media", exact: true }).click().catch(() => undefined);
    await page.waitForTimeout(500);
  } catch (err) {
    theme.error = String(err).slice(0, 600);
  }
  report.themeOutsideSettings = theme;
  saveReport();

  await expect(page.locator('canvas[aria-label^="Program frame"]')).toBeVisible();
  await shot(page, "10-editor-final.png");
  report.settingsStateFinal = await settingsState(page);
  saveReport();
});
