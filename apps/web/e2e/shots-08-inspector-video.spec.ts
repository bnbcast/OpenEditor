import { expect, test, type Locator, type Page } from "@playwright/test";
import { appendFileSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { clickClip, clipsOf, openEditor, readState, seek, settle } from "./helpers";

/**
 * S08 screenshot audit — DESKTOP INSPECTOR (video/clip properties).
 * Seeds the standard 3-scene fixture project via openEditor(), clears the
 * selection for the empty state, selects the Main video clip with a real
 * mouse click, wheels the inspector scroll area with the real mouse wheel,
 * changes the Scale numeric field with real keyboard input, clicks every
 * presented inspector tab (Video/Audio/Speed/Color/AI), expands collapsed
 * sections, and screenshots everything to the audit folder.
 * Tolerant by design: every step is logged (inspector-dump.txt beside the
 * screenshots); only the seeding + the scale persistence are hard asserts,
 * so one dead control does not lose the rest of the evidence.
 */
const SHOTS =
  process.env.SHOTS_08_DIR ??
  join(process.env.OPENREEL_E2E_SCREENSHOT_DIR ?? join(process.cwd(), "test-results", "shots"), "08-inspector-video");
const DUMP = join(SHOTS, "inspector-dump.txt");

function log(line: string): void {
  console.log(line);
  try {
    appendFileSync(DUMP, line + "\n");
  } catch {
    /* shots dir may not exist yet on the very first line */
  }
}

async function shotBoth(page: Page, inspector: Locator, full: string, crop: string): Promise<void> {
  mkdirSync(SHOTS, { recursive: true });
  await page.screenshot({ path: join(SHOTS, full) });
  await inspector.screenshot({ path: join(SHOTS, crop) }).catch(async () => {
    await page.screenshot({ path: join(SHOTS, crop) });
  });
  log(`SHOT ${full} + ${crop}`);
}

async function wheelInspector(page: Page, inspector: Locator, dy: number): Promise<void> {
  const box = await inspector.boundingBox();
  if (!box) throw new Error("inspector not visible for wheel");
  await page.mouse.move(box.x + box.width / 2, box.y + box.height * 0.6);
  await page.mouse.wheel(0, dy);
  await settle(page, 700);
}

interface DumpRow {
  tag: string;
  label: string;
  kind: string;
  value: string;
  disabled: boolean;
  pressed: string | null;
  checked: string | null;
  selected: string | null;
  w: number;
  h: number;
  clipped: boolean;
}

async function dumpInspector(page: Page, label: string): Promise<void> {
  const data = await page
    .evaluate(() => {
      const root = document.querySelector('[data-tour="inspector"]') as HTMLElement | null;
      if (!root) return { text: "(no inspector)", rows: [] as DumpRow[], scroll: null as string | null, clipType: null as string | null };
      const viewport = root.querySelector('[data-radix-scroll-area-viewport]') as HTMLElement | null;
      const rows: DumpRow[] = [];
      const els = root.querySelectorAll('button, input, select, textarea, [role="slider"], [role="switch"], [role="tab"], [role="combobox"]');
      for (const el of Array.from(els)) {
        const r = (el as HTMLElement).getBoundingClientRect();
        if (r.width === 0 || r.height === 0) continue;
        const cs = getComputedStyle(el as HTMLElement);
        if (cs.display === "none" || cs.visibility === "hidden") continue;
        const aria = el.getAttribute("aria-label") ?? "";
        const text = (el.textContent ?? "").trim().replace(/\s+/g, " ").slice(0, 70);
        const input = el as HTMLInputElement;
        rows.push({
          tag: el.tagName.toLowerCase(),
          label: aria || text || (el as HTMLInputElement).placeholder || "",
          kind: el.getAttribute("role") ?? (el as HTMLInputElement).type ?? el.tagName.toLowerCase(),
          value:
            el.getAttribute("role") === "slider"
              ? `${el.getAttribute("aria-valuenow") ?? ""}${el.getAttribute("aria-valuetext") ?? ""}`
              : "value" in el
                ? String((el as HTMLInputElement).value ?? "").slice(0, 40)
                : text,
          disabled: Boolean((el as HTMLInputElement).disabled) || el.getAttribute("aria-disabled") === "true",
          pressed: el.getAttribute("aria-pressed"),
          checked: el.getAttribute("aria-checked"),
          selected: el.getAttribute("aria-selected"),
          w: Math.round(r.width),
          h: Math.round(r.height),
          clipped: el.tagName !== "INPUT" && (el as HTMLElement).scrollWidth > (el as HTMLElement).clientWidth + 2,
        });
      }
      return {
        text: (root.innerText ?? "").slice(0, 7000),
        rows,
        scroll: viewport
          ? `scrollTop=${viewport.scrollTop} scrollHeight=${viewport.scrollHeight} clientHeight=${viewport.clientHeight}`
          : "no radix viewport found",
        clipType: root.getAttribute("data-clip-type"),
      };
    })
    .catch((e) => ({ text: `(dump failed: ${(e as Error).message})`, rows: [] as DumpRow[], scroll: null, clipType: null }));

  log(`\n===== DUMP ${label} clipType=${data.clipType ?? "?"} ${data.scroll ?? ""} =====`);
  log("--- visible innerText ---");
  log(data.text);
  log("--- visible controls (label | kind | value | disabled | pressed/checked/selected | size | clipped) ---");
  for (const r of data.rows) {
    log(
      `${r.tag} | ${r.label} | ${r.kind} | val=${JSON.stringify(r.value)} | dis=${r.disabled} | pressed=${r.pressed} checked=${r.checked} sel=${r.selected} | ${r.w}x${r.h}${r.clipped ? " CLIPPED?" : ""}`,
    );
  }
}

async function tryExpand(page: Page, inspector: Locator, titlePart: string): Promise<boolean> {
  const btn = inspector.getByRole("button", { name: new RegExp(`Expand ${titlePart}`, "i") }).first();
  try {
    if ((await btn.count()) === 0) {
      log(`EXPAND "${titlePart}": NOT FOUND (no Expand button)`);
      return false;
    }
    await btn.scrollIntoViewIfNeeded();
    await btn.click({ timeout: 5_000 });
    await settle(page, 900);
    log(`EXPAND "${titlePart}": clicked`);
    return true;
  } catch (e) {
    log(`EXPAND "${titlePart}": FAILED ${(e as Error).message.slice(0, 160)}`);
    return false;
  }
}

async function clickTab(page: Page, inspector: Locator, name: string): Promise<boolean> {
  try {
    const tab = inspector.getByRole("tab", { name, exact: true }).first();
    await tab.scrollIntoViewIfNeeded().catch(() => undefined);
    await tab.click({ timeout: 6_000 });
    await settle(page, 1400);
    log(`TAB "${name}": clicked`);
    return true;
  } catch (e) {
    log(`TAB "${name}": FAILED ${(e as Error).message.slice(0, 200)}`);
    return false;
  }
}

test.describe.configure({ mode: "serial" });
test.use({ viewport: { width: 1600, height: 900 }, deviceScaleFactor: 2 });

test("S08 inspector video: empty, video tab, wheel scroll, scale change, all tabs, reset", async ({ page }) => {
  test.setTimeout(300_000);
  mkdirSync(SHOTS, { recursive: true });
  writeFileSync(DUMP, `S08 inspector dump ${new Date().toISOString()}\n`);
  const inspector = page.locator('[data-tour="inspector"]').first();

  // ── Seed ────────────────────────────────────────────────────────────────
  await openEditor(page); // imports three-scenes.mp4 fixture, adds 1 clip to Main
  await settle(page, 1500);
  const seeded = clipsOf(await readState(page), "Main");
  expect(seeded.length, "fixture clip seeded on Main track").toBeGreaterThanOrEqual(1);
  const clip = seeded[0];
  log(`SEEDED clip id=${clip.id} start=${clip.start} dur=${clip.duration}`);

  // ── 01: no clip selected ────────────────────────────────────────────────
  await page.evaluate(() => {
    const w = window as unknown as { __openreelE2E?: { ui?: { getState(): { clearSelection?: () => void } } } };
    w.__openreelE2E?.ui?.getState()?.clearSelection?.();
  });
  await settle(page, 1200);
  let st = await readState(page);
  log(`01 selected after clearSelection attempt: ${JSON.stringify(st.selected)}`);
  if (st.selected.length > 0) {
    await page.mouse.click(30, 30); // top-left chrome, harmless focus away
    await page.keyboard.press("Escape");
    await settle(page, 800);
    st = await readState(page);
    log(`01 selected after Escape fallback: ${JSON.stringify(st.selected)}`);
  }
  await shotBoth(page, inspector, "01-none.png", "01b-none-inspector.png");
  await dumpInspector(page, "01-none");

  // ── 02: select the video clip (real click on timeline clip) ────────────
  await seek(page, 1);
  await clickClip(page, clip.id);
  await expect(inspector.getByRole("tab", { name: "Video", exact: true })).toBeVisible({ timeout: 15_000 });
  await settle(page, 1800);
  st = await readState(page);
  log(`02 selected: ${JSON.stringify(st.selected)} playhead=${st.playhead}`);
  await shotBoth(page, inspector, "02-video.png", "02b-video-inspector.png");
  await dumpInspector(page, "02-video-top");

  // ── 03: mouse-wheel the inspector down through the Video tab ───────────
  await wheelInspector(page, inspector, 1100);
  await shotBoth(page, inspector, "03-video-scrolled.png", "03b-video-scrolled-inspector.png");
  await dumpInspector(page, "03-video-scrolled1");
  await wheelInspector(page, inspector, 1100);
  await shotBoth(page, inspector, "03c-video-scrolled2.png", "03d-video-scrolled2-inspector.png");
  await dumpInspector(page, "03-video-scrolled2");

  // Expand the collapsed lower sections of the Video tab (Effects incl.
  // Keyframes/Animate, then Crop & stabilize incl. Advanced transform).
  await tryExpand(page, inspector, "Effects");
  await shotBoth(page, inspector, "03e-video-effects-expanded.png", "03f-video-effects-expanded-inspector.png");
  await dumpInspector(page, "03-video-effects-expanded");
  await wheelInspector(page, inspector, 900);
  await shotBoth(page, inspector, "03g-video-lower.png", "03h-video-lower-inspector.png");
  await dumpInspector(page, "03-video-lower");
  await tryExpand(page, inspector, "Crop & stabilize");
  await shotBoth(page, inspector, "03i-video-crop-stabilize.png", "03j-video-crop-stabilize-inspector.png");
  await dumpInspector(page, "03-video-crop-stabilize-expanded");

  // ── 04: change one numeric control — Scale 100% -> 60% ─────────────────
  await wheelInspector(page, inspector, -8000);
  await settle(page, 600);
  const scaleBefore = await page.evaluate((id) => {
    const w = window as unknown as { __openreelE2E: { project: { getState(): { getClip(i: string): { transform?: { scale?: { x: number } } } | undefined } } } };
    return w.__openreelE2E.project.getState().getClip(id)?.transform?.scale?.x ?? null;
  }, clip.id);
  log(`04 scale.x BEFORE=${scaleBefore}`);
  let scaleChanged = false;
  try {
    const scaleInput = inspector.locator('input[aria-label="Scale"]').filter({ visible: true }).first();
    await scaleInput.scrollIntoViewIfNeeded();
    const beforeVal = await scaleInput.inputValue();
    log(`04 Scale input visible value BEFORE=${JSON.stringify(beforeVal)}`);
    await scaleInput.click();
    await scaleInput.fill("60");
    await page.keyboard.press("Tab"); // ValueField commits on blur
    await settle(page, 1200);
    const afterVal = await scaleInput.inputValue().catch(() => "(gone)");
    log(`04 Scale input value AFTER fill+Tab=${JSON.stringify(afterVal)}`);
    await expect
      .poll(
        async () =>
          page.evaluate((id) => {
            const w = window as unknown as { __openreelE2E: { project: { getState(): { getClip(i: string): { transform?: { scale?: { x: number } } } | undefined } } } };
            return w.__openreelE2E.project.getState().getClip(id)?.transform?.scale?.x ?? null;
          }, clip.id),
        { timeout: 10_000 },
      )
      .toBeCloseTo(0.6, 2);
    scaleChanged = true;
    log(`04 RESULT: scale persisted to 0.6 in store — PASS`);
  } catch (e) {
    log(`04 RESULT: scale change FAILED ${(e as Error).message.slice(0, 300)}`);
  }
  await wheelInspector(page, inspector, -4000);
  await shotBoth(page, inspector, "04-video-scale60.png", "04b-video-scale60-inspector.png");
  await dumpInspector(page, "04-video-after-scale-change");
  log(`04 scaleChanged=${scaleChanged}`);

  // ── Tabs: Audio / Speed / Color / AI ────────────────────────────────────
  const tabs: Array<{ name: string; file: string; expand?: string[] }> = [
    { name: "Audio", file: "05-tab-audio", expand: ["Advanced audio tools"] },
    { name: "Speed", file: "06-tab-speed", expand: ["Speed & Direction", "Stabilization", "Speed Curves"] },
    { name: "Color", file: "07-tab-color", expand: ["Color Grading", "HSL Secondary", "Comparison View"] },
    { name: "AI", file: "08-tab-ai" },
  ];
  for (const t of tabs) {
    const ok = await clickTab(page, inspector, t.name);
    if (!ok) {
      await shotBoth(page, inspector, `${t.file}-FAILED.png`, `${t.file}-FAILED-inspector.png`);
      continue;
    }
    await wheelInspector(page, inspector, -4000).catch(() => undefined);
    await settle(page, 1000);
    await shotBoth(page, inspector, `${t.file}.png`, `${t.file}-inspector.png`);
    await dumpInspector(page, `${t.name}-top`);
    await wheelInspector(page, inspector, 1100);
    await shotBoth(page, inspector, `${t.file}-scrolled.png`, `${t.file}-scrolled-inspector.png`);
    await dumpInspector(page, `${t.name}-scrolled`);
    for (const section of t.expand ?? []) {
      await tryExpand(page, inspector, section.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
      await settle(page, 700);
      await dumpInspector(page, `${t.name}-expanded-${section}`);
    }
    if ((t.expand ?? []).length > 0) {
      await shotBoth(page, inspector, `${t.file}-expanded.png`, `${t.file}-expanded-inspector.png`);
    }
  }

  // ── Reset + keyframe state (back on Video tab) ──────────────────────────
  await clickTab(page, inspector, "Video");
  await wheelInspector(page, inspector, -8000).catch(() => undefined);
  await dumpInspector(page, "09-back-on-video-before-reset");
  const resetBtn = inspector.getByRole("button", { name: "Reset clip transform" }).first();
  const resetCount = await resetBtn.count();
  log(`09 reset button count=${resetCount} visible=${resetCount ? await resetBtn.isVisible().catch(() => false) : false}`);
  if (resetCount > 0) {
    await resetBtn.click().catch((e) => log(`09 reset click failed: ${(e as Error).message.slice(0, 160)}`));
    await settle(page, 1200);
    const afterReset = await page
      .evaluate((id) => {
        const w = window as unknown as { __openreelE2E: { project: { getState(): { getClip(i: string): { transform?: { scale?: { x: number } } } | undefined } } } };
        return w.__openreelE2E.project.getState().getClip(id)?.transform?.scale?.x ?? null;
      }, clip.id)
      .catch(() => null);
    log(`09 scale.x AFTER reset click=${afterReset} (was 0.6 if 04 passed)`);
  }
  await shotBoth(page, inspector, "09-video-after-reset.png", "09b-video-after-reset-inspector.png");
  await dumpInspector(page, "09-video-after-reset");

  // Keyframe diamonds: presence/state only (dump lists them); do not add one,
  // to keep the scale/reset evidence above unambiguous.
  log("DONE S08");
  expect(scaleChanged, "Scale 60% persisted to clip transform (store scale.x=0.6)").toBe(true);
});
