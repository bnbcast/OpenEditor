import { expect, test, type Page } from "@playwright/test";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { clickClip, clipLocator, clipsOf, openEditor, readState, seek, settle, setZoom } from "./helpers";

/**
 * S09 — DESKTOP INSPECTOR · audio properties + audio tools (screenshot verification).
 *
 * Real app, real clicks: select the seeded clip (three-scenes.mp4 w/ sine audio, on Main),
 * open the inspector Audio tab, screenshot it, scroll it, move the Volume slider, drive
 * volume to its floor (no clip-mute switch exists in the Audio tab — recorded, not assumed),
 * move Fade in/out, visit the Speed tab for Pitch Correct, reopen Audio → Advanced audio
 * tools → Voice Over and attempt a level/record in real headless Chromium (no fake-mic
 * flags in the fallback-software project), then zoom the timeline for the clip waveform.
 * Every stage flushes controls-dump.json / transcription.txt next to the PNGs so a later
 * stage failure never loses earlier evidence. Soft failures are logged FAIL/BLOCKED in the
 * report; only the core "did the volume slider actually move" check hard-asserts at the end.
 */
const OUT =
  process.env.OPENREEL_09_SHOTS ??
  join(process.env.OPENREEL_E2E_SCREENSHOT_DIR ?? join(process.cwd(), "test-results", "shots"), "09-inspector-audio");
test.beforeAll(() => mkdirSync(OUT, { recursive: true }));

const report: Record<string, unknown> = { out: OUT, stages: {} };
const lines: string[] = [];
function log(stage: string, data: unknown): void {
  const text = typeof data === "string" ? data : JSON.stringify(data);
  console.log(`[09] ${stage} ${text}`);
  lines.push(`[09] ${stage} ${text}`);
  (report.stages as Record<string, unknown>)[stage] = data;
  flush();
}
function flush(): void {
  try {
    writeFileSync(join(OUT, "controls-dump.json"), JSON.stringify(report, null, 2));
    writeFileSync(join(OUT, "transcription.txt"), lines.join("\n") + "\n");
  } catch {
    /* evidence dir writable in practice; console log is the fallback */
  }
}
async function shot(page: Page, name: string, locator?: ReturnType<Page["locator"]>): Promise<string> {
  const path = join(OUT, name);
  try {
    if (locator) await locator.screenshot({ path });
    else await page.screenshot({ path });
    log(`shot:${name}`, "ok");
  } catch (e) {
    log(`shot:${name}`, `FAILED ${String(e).slice(0, 300)}`);
  }
  return path;
}

const inspector = (page: Page) => page.locator('[data-tour="inspector"]');

async function dumpInspector(page: Page): Promise<Record<string, unknown>> {
  return page.evaluate(() => {
    const root = document.querySelector('[data-tour="inspector"]');
    if (!root) return { missing: true };
    const txt = (el: Element) => (el.getAttribute("aria-label") || el.textContent || "").trim().replace(/\s+/g, " ").slice(0, 90);
    const vis = (el: Element) => {
      const r = (el as HTMLElement).getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    };
    return {
      scroll: { top: (root as HTMLElement).scrollTop, height: (root as HTMLElement).scrollHeight, client: (root as HTMLElement).clientHeight },
      headings: [...root.querySelectorAll("h2,h3,h4")].map((e) => txt(e)).filter(Boolean),
      sliders: [...root.querySelectorAll('[role="slider"]')].map((e) => ({
        label: txt(e), now: e.getAttribute("aria-valuenow"), min: e.getAttribute("aria-valuemin"),
        max: e.getAttribute("aria-valuemax"), text: e.getAttribute("aria-valuetext"),
      })),
      spinbuttons: [...root.querySelectorAll('[role="spinbutton"]')].map((e) => ({
        label: txt(e), value: (e as HTMLInputElement).value ?? e.textContent?.trim(),
      })),
      switches: [...root.querySelectorAll('[role="switch"]')].map((e) => ({
        label: txt(e), checked: e.getAttribute("aria-checked"), disabled: (e as HTMLButtonElement).disabled,
      })),
      checkboxes: [...root.querySelectorAll('input[type="checkbox"]')].map((e) => ({
        id: (e as HTMLInputElement).id, testid: e.getAttribute("data-testid"), checked: (e as HTMLInputElement).checked, disabled: (e as HTMLInputElement).disabled,
      })),
      buttons: [...root.querySelectorAll("button")].filter(vis).map((e) => ({
        label: txt(e), expanded: e.getAttribute("aria-expanded"), pressed: e.getAttribute("aria-pressed"), disabled: (e as HTMLButtonElement).disabled,
      })),
      selects: [...root.querySelectorAll("select")].map((e) => ({
        testid: e.getAttribute("data-testid"), value: (e as HTMLSelectElement).value,
        options: [...(e as HTMLSelectElement).options].map((o) => `${o.value}=${o.text}`),
      })),
      comboboxes: [...root.querySelectorAll('[role="combobox"]')].map((e) => txt(e)),
      sectionButtons: [...root.querySelectorAll("button[aria-expanded]")].map((e) => ({ label: txt(e), expanded: e.getAttribute("aria-expanded") })),
      linkButtonsMute: [...root.querySelectorAll("button,[role='switch'],[role='checkbox']")]
        .filter((e) => /mute/i.test(txt(e))).map((e) => ({ label: txt(e), tag: e.tagName, role: e.getAttribute("role"), checked: e.getAttribute("aria-checked") })),
      text: (root as HTMLElement).innerText?.slice(0, 7000),
    };
  });
}

async function clipAudio(page: Page, clipId: string): Promise<Record<string, unknown>> {
  return page.evaluate((id) => {
    const e = (window as any).__openreelE2E;
    const clip = e.project.getState().project.timeline.tracks.flatMap((t: any) => t.clips).find((c: any) => c.id === id);
    if (!clip) return { missing: true };
    return {
      volume: clip.volume, fade: clip.fade, pitchCorrection: clip.pitchCorrection,
      mutedProp: (clip as any).muted, speed: clip.speed,
      audioEffects: (clip.audioEffects ?? []).map((x: any) => `${x.type}:${x.enabled}`),
      automationVolume: clip.automation?.volume,
    };
  }, clipId);
}

async function sliderNow(page: Page, name: string): Promise<string | null> {
  const s = inspector(page).getByRole("slider", { name });
  if (!(await s.count())) return null;
  // .first() kept: count-guarded above (returns null if absent).
  return s.first().getAttribute("aria-valuenow");
}

test("S09 desktop inspector audio: properties, tools, voiceover headless, waveform", async ({ page }) => {
  test.setTimeout(420_000);
  await openEditor(page);

  // ── select clip → Audio tab ──────────────────────────────────────────────
  const state0 = await readState(page);
  const [clip] = clipsOf(state0, "Main");
  expect(clip, "seeded Main clip").toBeTruthy();
  await clickClip(page, clip.id);
  await inspector(page).getByRole("tab", { name: /^Audio$/ }).click();
  await settle(page, 800);
  const volSlider = inspector(page).getByRole("slider", { name: "Volume" });
  await volSlider.waitFor({ timeout: 20_000 }).catch(() => undefined);
  await expect(volSlider).toHaveCount(1);
  log("01-audio-tab", {
    volumeSliderVisible: await volSlider.isVisible().catch(() => false),
    volumeNow: await sliderNow(page, "Volume"),
    clip: await clipAudio(page, clip.id),
  });
  log("01-dump", await dumpInspector(page));
  await shot(page, "01-audio.png");
  await shot(page, "01-inspector-audio-element.png", inspector(page));

  // ── scroll the audio section ─────────────────────────────────────────────
  await inspector(page).evaluate((el) => {
    const n = el as HTMLElement;
    n.scrollTop = Math.round(n.scrollHeight * 0.45);
  });
  await settle(page, 500);
  log("02-scrolled", await dumpInspector(page));
  await shot(page, "02-audio-scrolled.png");
  await shot(page, "02-inspector-scrolled-element.png", inspector(page));
  await inspector(page).evaluate((el) => { (el as HTMLElement).scrollTop = 0; });
  await settle(page, 300);

  // ── move the volume slider (real keyboard on the Radix thumb) ────────────
  const volBefore = await sliderNow(page, "Volume");
  await volSlider.focus();
  for (let i = 0; i < 10; i++) await page.keyboard.press("ArrowRight");
  await settle(page, 600);
  const volAfterArrows = await sliderNow(page, "Volume");
  const volSpin = inspector(page).getByRole("spinbutton", { name: "Volume value" });
  // .first() kept: count-guarded by the ternary below.
  const volSpinText = (await volSpin.count()) ? ((await volSpin.first().inputValue().catch(() => "")) || (await volSpin.first().textContent().catch(() => ""))) : null;
  log("03-volume", { before: volBefore, afterArrows: volAfterArrows, spinbutton: volSpinText, clip: await clipAudio(page, clip.id) });
  await shot(page, "03-volume-changed.png");
  await shot(page, "03-inspector-volume-element.png", inspector(page));

  // ── mute: is there a clip mute toggle in the Audio tab? ─────────────────
  const dumpNow = await dumpInspector(page);
  const muteCands = (dumpNow.linkButtonsMute as unknown[]) ?? [];
  log("04-mute-search", { candidatesInInspector: muteCands });
  if (muteCands.length) {
    // A real labelled mute control exists — click the first visible one (.first() kept: deliberately first match, inspector-scoped, chosen by count below).
    const cand = inspector(page).locator("button,[role='switch']").filter({ hasText: /mute/i }).first();
    const candLabel = inspector(page).locator("[aria-label]").filter({ hasLabel: /mute/i }).first();
    const target = (await cand.count()) ? cand : candLabel;
    await target.scrollIntoViewIfNeeded().catch(() => undefined);
    await target.click({ timeout: 5_000 }).catch((e) => log("04-mute-click", `FAILED ${String(e).slice(0, 200)}`));
    await settle(page, 500);
    log("04-mute-after-click", { clip: await clipAudio(page, clip.id), dump: await dumpInspector(page) });
  } else {
    log("04-mute", "ABSENT: no mute-labelled control in Audio tab inspector; using volume floor (-60 dB = silence) as mute-equivalent");
    await volSlider.focus();
    await page.keyboard.press("Home");
    await settle(page, 600);
  }
  const volAtFloor = await sliderNow(page, "Volume");
  log("04-mute-value", { volumeSliderNow: volAtFloor, clip: await clipAudio(page, clip.id) });
  await shot(page, "04-mute.png");
  await shot(page, "04-inspector-mute-element.png", inspector(page));

  // ── fades ────────────────────────────────────────────────────────────────
  const fadeInBefore = await sliderNow(page, "Fade in");
  const fadeIn = inspector(page).getByRole("slider", { name: "Fade in" });
  if (await fadeIn.count()) {
    await fadeIn.scrollIntoViewIfNeeded().catch(() => undefined);
    await fadeIn.focus();
    for (let i = 0; i < 5; i++) await page.keyboard.press("ArrowRight");
    await settle(page, 500);
  }
  const fadeOut = inspector(page).getByRole("slider", { name: "Fade out" });
  const fadeOutBefore = await sliderNow(page, "Fade out");
  if (await fadeOut.count()) {
    await fadeOut.scrollIntoViewIfNeeded().catch(() => undefined);
    await fadeOut.focus();
    for (let i = 0; i < 5; i++) await page.keyboard.press("ArrowRight");
    await settle(page, 500);
  }
  log("05-fades", {
    fadeIn: { before: fadeInBefore, after: await sliderNow(page, "Fade in") },
    fadeOut: { before: fadeOutBefore, after: await sliderNow(page, "Fade out") },
    clip: await clipAudio(page, clip.id),
  });
  await shot(page, "05-fades.png");
  await shot(page, "05-inspector-fades-element.png", inspector(page));

  // ── Speed tab: pitch/speed controls live there, not in Audio ────────────
  await inspector(page).getByRole("tab", { name: /^Speed$/ }).click().catch((e) => log("06-speed-tab", `click failed ${String(e).slice(0, 200)}`));
  await settle(page, 600);
  // Open collapsed sections so Pitch Correct (if inside one) is reachable.
  for (let guard = 0; guard < 8; guard++) {
    const collapsed = inspector(page).locator('button[aria-expanded="false"]');
    if (!(await collapsed.count())) break;
    // .first() kept: iterative by design (loop re-counts each pass, guard 8).
    await collapsed.first().click({ timeout: 1_500 }).catch(() => undefined);
    await settle(page, 200);
  }
  const pitchBefore = await clipAudio(page, clip.id);
  const pitchBtn = inspector(page).getByRole("button", { name: /Pitch Correct/i });
  const pitchCount = await pitchBtn.count();
  log("06-speed-dump-before-pitch", { pitchButtonCount: pitchCount, clip: pitchBefore, dump: await dumpInspector(page) });
  await shot(page, "06-speed-pitch.png");
  if (pitchCount) {
    await pitchBtn.scrollIntoViewIfNeeded().catch(() => undefined);
    await pitchBtn.click({ timeout: 5_000 }).catch((e) => log("06-pitch-click", `FAILED ${String(e).slice(0, 200)}`));
    await settle(page, 500);
    log("06-speed-after-pitch", { clip: await clipAudio(page, clip.id) });
    await shot(page, "06-speed-pitch-toggled.png");
  }

  // ── back to Audio → Advanced audio tools → Voice Over ───────────────────
  await inspector(page).getByRole("tab", { name: /^Audio$/ }).click();
  await settle(page, 600);
  // Intentionally page-level (not a locator interaction): inventories top-bar "Record" buttons only.
  const recordBtnCount = await page.getByRole("button", { name: "Record", exact: true }).count();
  log("07-record-entry", { topRecordButtonCount: recordBtnCount });
  // .first() kept on advanced/voHeader below: count-guarded (and, for the text fallback, text match can hit nested spans).
  const advanced = inspector(page).getByRole("button", { name: /Advanced audio tools/i }).first();
  if (await advanced.count()) {
    await advanced.scrollIntoViewIfNeeded().catch(() => undefined);
    await advanced.click({ timeout: 5_000 }).catch((e) => log("07-advanced-click", `FAILED ${String(e).slice(0, 200)}`));
    await settle(page, 500);
  } else {
    log("07-advanced", "header button not found by role; trying text click");
    await inspector(page).locator("button").filter({ hasText: "Advanced audio tools" }).first().click({ timeout: 5_000 }).catch((e) => log("07-advanced-click2", `FAILED ${String(e).slice(0, 200)}`));
    await settle(page, 500);
  }
  const voHeader = inspector(page).getByRole("button", { name: /^Voice Over/ }).first();
  if (await voHeader.count()) {
    await voHeader.scrollIntoViewIfNeeded().catch(() => undefined);
    await voHeader.click({ timeout: 5_000 }).catch((e) => log("07-vo-header-click", `FAILED ${String(e).slice(0, 200)}`));
  } else {
    await page.evaluate(() => {
      const root = document.querySelector('[data-tour="inspector"]');
      const btn = [...(root?.querySelectorAll("button") ?? [])].find((b) => (b.textContent ?? "").trim().startsWith("Voice Over"));
      (btn as HTMLElement | undefined)?.click();
    });
  }
  await settle(page, 900);
  const voPanel = page.getByTestId("voiceover-panel");
  const voVisible = await voPanel.isVisible().catch(() => false);
  const voInfo = voVisible ? await voPanel.evaluate((el) => ({
    phase: el.getAttribute("data-phase"),
    text: (el as HTMLElement).innerText?.slice(0, 2500),
    error: el.querySelector('[data-testid="voiceover-error"]')?.textContent?.trim() ?? null,
    deviceOptions: [...el.querySelectorAll('[data-testid="voiceover-device"] option')].map((o) => `${(o as HTMLOptionElement).value}=${o.textContent}`),
    recordButton: (() => { const b = [...el.querySelectorAll("button")].find((x) => /Record Voice Over|Adding Voice Over/.test(x.getAttribute("aria-label") ?? "")); return b ? { label: b.getAttribute("aria-label"), disabled: (b as HTMLButtonElement).disabled, text: b.textContent?.trim() } : null; })(),
    monitorButton: el.querySelector('[data-testid="voiceover-monitor"]')?.textContent?.trim(),
    preroll: (el.querySelector('[data-testid="voiceover-preroll"]') as HTMLSelectElement | null)?.value ?? null,
    punch: (() => { const c = el.querySelector('[data-testid="voiceover-punch"]') as HTMLInputElement | null; return c ? { checked: c.checked, disabled: c.disabled } : null; })(),
    muteDuring: (() => { const c = el.querySelector('[data-testid="voiceover-mute"]') as HTMLInputElement | null; return c ? { checked: c.checked, disabled: c.disabled } : null; })(),
    meterNow: el.querySelector('[data-testid="voiceover-meter"]')?.getAttribute("aria-valuenow") ?? null,
    subline: el.querySelector('[data-testid="voiceover-subline"]')?.textContent?.trim() ?? null,
  })) : null;
  log("07-voiceover-panel", { visible: voVisible, info: voInfo });
  await shot(page, "07-voiceover.png");
  if (voVisible) await shot(page, "07-voiceover-element.png", voPanel);

  // ── honest headless attempt: Record (no fake-mic flags in this project) ─
  if (voVisible) {
    const target = voPanel.getByRole("button", { name: "Record Voice Over" });
    if (await target.count()) {
      await target.click({ timeout: 5_000 }).catch((e) => log("08-record-click", `FAILED ${String(e).slice(0, 200)}`));
      // Poll briefly for an honest error OR a phase change.
      let phase = "";
      let errText: string | null = null;
      for (let i = 0; i < 16; i++) {
        await settle(page, 500);
        phase = (await voPanel.getAttribute("data-phase").catch(() => "")) ?? "";
        errText = await voPanel.getByTestId("voiceover-error").textContent().catch(() => null);
        if (errText || (phase && phase !== "idle")) break;
      }
      log("08-voiceover-attempt", { phase, error: errText });
      await shot(page, "08-voiceover-attempt.png");
      await shot(page, "08-voiceover-attempt-element.png", voPanel);
      if (phase === "recording" || phase === "countdown") {
        // It somehow recorded: stop cleanly so no dangling take state.
        await voPanel.getByRole("button", { name: "Stop & Add to Timeline" }).click({ timeout: 5_000 }).catch(() => undefined);
        await settle(page, 1500);
        log("08-after-stop", { phase: await voPanel.getAttribute("data-phase"), error: await voPanel.getByTestId("voiceover-error").textContent().catch(() => null) });
      } else if (!errText && phase === "idle") {
        // No error surfaced: try the level check, which also opens the mic.
        log("08-checklevel", "Record produced neither phase change nor error in 8s; trying Check level");
        await voPanel.getByTestId("voiceover-monitor").click({ timeout: 5_000 }).catch(() => undefined);
        await settle(page, 4000);
        log("08-checklevel-result", {
          phase: await voPanel.getAttribute("data-phase").catch(() => null),
          error: await voPanel.getByTestId("voiceover-error").textContent().catch(() => null),
        });
        await shot(page, "08-voiceover-checklevel.png");
      }
    } else {
      log("08-voiceover-attempt", "Record Voice Over button not found");
    }
  }

  // ── timeline waveform, zoomed ────────────────────────────────────────────
  await seek(page, 1);
  await setZoom(page, 140);
  await settle(page, 800);
  const clipEl = clipLocator(page, clip.id);
  await clipEl.scrollIntoViewIfNeeded().catch(() => undefined);
  let waveInfo: Record<string, unknown> | null = null;
  try {
    await expect.poll(async () => {
      waveInfo = await clipEl.evaluate((el) => {
        const w = el.querySelector("[data-clip-waveform]");
        return {
          attr: w?.getAttribute("data-clip-waveform") ?? null,
          rects: el.querySelectorAll("svg rect").length,
          canvases: el.querySelectorAll("canvas").length,
          text: (el.textContent ?? "").trim().slice(0, 160),
        };
      }).catch(() => null);
      return ((waveInfo?.rects as number) ?? 0) > 0;
    }, { timeout: 20_000, intervals: [500] }).toBe(true);
  } catch {
    log("09-waveform-poll", `no waveform bars after 20s; last=${JSON.stringify(waveInfo)}`);
  }
  log("09-waveform", waveInfo);
  await shot(page, "09-timeline-waveform.png");
  await shot(page, "09-clip-waveform-element.png", clipEl);

  // ── final core assertion (after all evidence is captured) ───────────────
  log("summary", {
    volume: { before: volBefore, afterArrows: volAfterArrows, atFloor: volAtFloor },
    clipVolumeNow: (await clipAudio(page, clip.id)).volume,
    voiceoverVisible: voVisible,
  });
  expect(volAfterArrows, "volume slider moved after 10x ArrowRight").not.toBe(volBefore);
  expect(volAfterArrows).not.toBeNull();
});
