import { expect, test, type Page } from "@playwright/test";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

/**
 * S14 screenshot audit: MOBILE AI SHEET + MOBILE CAPTIONS SHEET (phone, Pixel 7).
 *
 * Canonical spec lives under e2e/mobile/ because playwright.config.ts's
 * mobile-pixel project testMatch is /[\\/]mobile[\\/].*\.spec\.ts$/ (the brief's
 * literal path e2e/shots-14-mobile-ai-captions.spec.ts holds a thin pointer,
 * same pattern as S04). Run: --project=mobile-pixel with
 * OPENREEL_E2E_CHANNEL=chromium, OPENREEL_E2E_DIST=<apps/web/dist>,
 * OPENREEL_E2E_PORT=<port> (playwright.config.ts default 5391).
 *
 * Reaching the editor (android-ui.spec.ts + S04 pattern): Capacitor Android
 * stub -> MobileProjectHome -> "New project" -> "Start empty".
 *  - AI sheet: header ".mobile-editor-ai" (aria-label "AI assist",
 *    MobileEditorHeader) sets panels.agentChat visible -> ChatPanel phone
 *    branch renders MobileAISheet ("AI assist" dialog).
 *  - Captions sheet: dock "Captions" tool (MobileEditorTools.onTool ->
 *    setMobileCaptionsOpen(true)) -> MobileCaptionSheet ("Captions" dialog).
 *
 * Safety: AI "Send" is clicked ONCE with "add a title". Source check
 * (chat-store.ts send()): default connection is openai/gpt-4o with empty
 * apiKey, so send() returns the "Add your session API key..." guard error
 * BEFORE any network call. External requests are captured and reported.
 * The Whisper "Download" button in the captions popover is NEVER clicked
 * (default model is ~760 MB); it is only screenshotted/recorded. The Auto
 * "Generate captions" primary is disabled on an empty project (no source
 * clip), so only its state is recorded. Mic is never clicked (speech
 * permission/network); only its state + hint are recorded.
 *
 * Screenshots -> per-spec subdir under OPENREEL_E2E_SCREENSHOT_DIR
 * (default test-results/shots/14-mobile-ai-captions/).
 * Every section is wrapped: a failure in one surface is recorded (and
 * screenshotted) without skipping the other, and a report.json inventory
 * of every control state is written at the end.
 */

const OUT_DIR =
  process.env.SHOTS_14_DIR ??
  join(process.env.OPENREEL_E2E_SCREENSHOT_DIR ?? join(process.cwd(), "test-results", "shots"), "14-mobile-ai-captions");

async function shot(page: Page, name: string): Promise<void> {
  await page.screenshot({ path: join(OUT_DIR, name) });
  console.log(`[S14] SHOT ${name}`);
}

type Box = { x: number; y: number; w: number; h: number; right: number; bottom: number };
type Ctrl = {
  text: string; ariaLabel: string | null; disabled: unknown; pressed: string | null;
  dataState: string | null; role: string | null; box: Box & { found: boolean };
};

async function controls(page: Page, rootSel: string, sel: string): Promise<Ctrl[]> {
  return page.evaluate(
    ({ rootSel, sel }) => {
      const root = document.querySelector(rootSel) ?? document.body;
      return Array.from(root.querySelectorAll(sel)).map((el) => {
        const h = el as HTMLElement;
        const r = h.getBoundingClientRect();
        return {
          text: (h.getAttribute("aria-label") || h.textContent || "").replace(/\s+/g, " ").trim().slice(0, 140),
          ariaLabel: h.getAttribute("aria-label"),
          disabled: (h as HTMLButtonElement).disabled ?? h.getAttribute("aria-disabled"),
          pressed: h.getAttribute("aria-pressed"),
          dataState: h.getAttribute("data-state"),
          role: h.getAttribute("role"),
          box: { found: true, x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height), right: Math.round(r.right), bottom: Math.round(r.bottom) },
        };
      });
    },
    { rootSel, sel },
  );
}

async function rectOf(page: Page, sel: string, rootSel = "body"): Promise<Box & { found: boolean }> {
  return page.evaluate(
    ({ sel, rootSel }) => {
      const root = document.querySelector(rootSel) ?? document.body;
      const el = root.querySelector(sel) as HTMLElement | null;
      if (!el) return { found: false, x: 0, y: 0, w: 0, h: 0, right: 0, bottom: 0 };
      const r = el.getBoundingClientRect();
      return { found: true, x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height), right: Math.round(r.right), bottom: Math.round(r.bottom) };
    },
    { sel, rootSel },
  );
}

/** visualViewport / keyboard-inset evidence for a focused field inside a sheet. */
async function keyboardMetrics(page: Page, sheetSel: string, inputSel: string) {
  return page.evaluate(
    ({ sheetSel, inputSel }) => {
      const vv = window.visualViewport;
      const sheet = document.querySelector(sheetSel) as HTMLElement | null;
      const input = document.querySelector(inputSel) as HTMLElement | null;
      const r = input?.getBoundingClientRect();
      const sr = sheet?.getBoundingClientRect();
      const active = document.activeElement as HTMLElement | null;
      return {
        activeTag: active?.tagName ?? null,
        activeAriaLabel: active?.getAttribute("aria-label"),
        activeValue: (active as HTMLTextAreaElement | null)?.value ?? null,
        innerWidth: window.innerWidth,
        innerHeight: window.innerHeight,
        visualViewport: vv ? { width: Math.round(vv.width), height: Math.round(vv.height), offsetTop: Math.round(vv.offsetTop), scale: vv.scale } : null,
        sheetInlinePaddingBottom: sheet?.style.paddingBottom ?? null,
        sheetComputedPaddingBottom: sheet ? getComputedStyle(sheet).paddingBottom : null,
        sheetBox: sr ? { y: Math.round(sr.y), h: Math.round(sr.height), bottom: Math.round(sr.bottom) } : null,
        inputBox: r ? { x: Math.round(r.x), y: Math.round(r.y), h: Math.round(r.height), bottom: Math.round(r.bottom), right: Math.round(r.right) } : null,
        inputBelowVisualViewport: r && vv ? r.bottom > vv.height + vv.offsetTop + 1 : null,
        inputBelowInnerHeight: r ? r.bottom > window.innerHeight + 1 : null,
      };
    },
    { sheetSel, inputSel },
  );
}

test("mobile AI sheet + mobile captions sheet: real interactions and screenshots", async ({ page, baseURL }) => {
  test.setTimeout(300_000);
  mkdirSync(OUT_DIR, { recursive: true });
  const failures: string[] = [];
  const report: Record<string, unknown> = { failures };
  const note = (cond: boolean, msg: string) => { if (!cond) failures.push(msg); console.log(`[S14] ${cond ? "ok" : "FAIL"} ${msg}`); };
  const externalRequests: string[] = [];
  // "Local" = the app origin sibling specs navigate to via relative goto("/"):
  // playwright.config.ts baseURL (http://localhost:${OPENREEL_E2E_PORT ?? 5391}),
  // surfaced here as the baseURL fixture (cf. agent-visual-edit.spec.ts).
  const localOrigin = baseURL
    ? new URL(baseURL).origin
    : `http://localhost:${Number(process.env.OPENREEL_E2E_PORT ?? 5391)}`;
  page.on("request", (req) => {
    const u = req.url();
    if (!/^https?:\/\//.test(u)) return;
    let origin: string;
    try {
      origin = new URL(u).origin;
    } catch {
      return;
    }
    if (origin !== localOrigin) externalRequests.push(u);
  });

  // ---------- Capacitor Android stub (android-ui.spec.ts pattern) ----------
  await page.addInitScript(() => {
    (window as any).Capacitor = { getPlatform: () => "android", isNativePlatform: () => true };
    try {
      localStorage.setItem("openreel-onboarding-complete", "true");
      localStorage.setItem("openreel-mograph-tour-complete", "true");
    } catch { /* storage unavailable */ }
  });
  await page.goto("/");

  // ---------- Mobile home -> empty editor ----------
  const home = page.locator(".mobile-project-home[data-platform='android']");
  await expect(home).toBeVisible({ timeout: 30_000 });
  await expect(page.getByRole("heading", { name: "Projects", exact: true })).toBeVisible();
  await page.waitForTimeout(800);
  await shot(page, "00-home.png");

  await page.getByRole("button", { name: /New project/ }).click();
  await page.waitForTimeout(500);
  await shot(page, "00b-new-project-menu.png");
  const startEmpty = page.getByRole("menuitem", { name: /Start empty/ }).first();
  await expect(startEmpty).toBeVisible({ timeout: 10_000 });
  await startEmpty.click();

  await expect(page.locator(".editor-shell")).toBeVisible({ timeout: 60_000 });
  await expect(page.locator(".mobile-tool-dock")).toBeVisible({ timeout: 30_000 });
  await page.waitForTimeout(1_500);
  await shot(page, "00c-editor-empty.png");
  report.dockButtons = await controls(page, ".mobile-tool-dock", ".mobile-tool-button")
    .then((cs) => cs.map((c) => c.text));
  console.log(`[S14] dock buttons: ${JSON.stringify(report.dockButtons)} viewport=${page.viewportSize()?.width}x${page.viewportSize()?.height}`);

  const aiDialog = page.getByRole("dialog", { name: "AI assist" });
  const captionsDialog = page.getByRole("dialog", { name: "Captions" });

  // ================= AI SHEET =================
  try {
    await page.locator(".mobile-editor-ai").click();
    await expect(aiDialog).toBeVisible({ timeout: 15_000 });
    await expect(page.locator(".mobile-ai-sheet")).toBeVisible();
    await page.waitForTimeout(900);
    await shot(page, "01-ai-sheet.png");

    const ai: Record<string, unknown> = {};
    ai.sheetBox = await rectOf(page, ".mobile-ai-sheet");
    ai.scroll = await page.evaluate(() => {
      const el = document.querySelector(".mobile-ai-sheet .mobile-sheet-scroll");
      const vp = el?.querySelector("[data-radix-scroll-area-viewport]") as HTMLElement | null;
      return vp ? { scrollHeight: vp.scrollHeight, clientHeight: vp.clientHeight } : null;
    });
    ai.headingClose = await controls(page, ".mobile-ai-sheet .mobile-sheet-heading", "button");
    ai.providerPill = await controls(page, ".mobile-ai-sheet", ".mobile-ai-provider");
    ai.sheetTextStart = (await page.locator(".mobile-ai-sheet").innerText().catch(() => "")).replace(/\s+/g, " ").trim().slice(0, 500);
    ai.suggestions = await controls(page, ".mobile-ai-suggestions", "button");
    ai.composerBox = await rectOf(page, ".mobile-ai-composer", ".mobile-ai-sheet");
    ai.inputBox = await rectOf(page, ".mobile-ai-input textarea", ".mobile-ai-sheet");
    ai.sendBox = await rectOf(page, ".mobile-ai-send", ".mobile-ai-sheet");
    ai.micBox = await rectOf(page, ".mobile-ai-mic", ".mobile-ai-sheet");

    const ta = page.locator(".mobile-ai-input textarea");
    ai.textarea = {
      ariaLabel: await ta.getAttribute("aria-label"),
      placeholder: await ta.getAttribute("placeholder"),
      disabled: await ta.isDisabled().catch(() => null),
      value: await ta.inputValue().catch(() => null),
    };
    const mic = page.locator(".mobile-ai-mic");
    const micHintId = await mic.getAttribute("aria-describedby");
    ai.mic = {
      ariaLabel: await mic.getAttribute("aria-label"),
      ariaPressed: await mic.getAttribute("aria-pressed"),
      disabled: await mic.isDisabled().catch(() => null),
      hintId: micHintId,
      hintText: micHintId ? await page.evaluate((id) => document.getElementById(id)?.textContent?.trim() ?? null, micHintId) : null,
      speechSupported: await page.evaluate(() => Boolean((window as any).SpeechRecognition || (window as any).webkitSpeechRecognition)),
    };
    const send = page.locator(".mobile-ai-send");
    ai.sendInitial = { ariaLabel: await send.getAttribute("aria-label"), disabled: await send.isDisabled().catch(() => null) };
    report.aiInitial = ai;
    console.log(`[S14] AI initial: ${JSON.stringify(ai)}`);

    note(Array.isArray(ai.suggestions) && (ai.suggestions as unknown[]).length === 4, `AI suggestions count=${(ai.suggestions as unknown[] | null)?.length}`);
    note(ai.sendInitial.disabled === true, `AI Send disabled when draft empty (disabled=${ai.sendInitial.disabled})`);
    // Is the composer/input actually on-screen without scrolling the sheet?
    const sb = (ai.sheetBox as Box).bottom, ib = (ai.inputBox as Box).bottom;
    console.log(`[S14] AI composer visibility: sheetBottom=${sb} inputBottom=${ib} composerInSheetWithoutScroll=${ib <= sb + 1}`);

    // Suggestion tap fills the draft (does not send).
    await page.locator(".mobile-ai-suggestions button", { hasText: "Add music" }).click();
    await page.waitForTimeout(400);
    const afterSuggestion = await ta.inputValue().catch(() => null);
    report.aiAfterSuggestionTap = { textareaValue: afterSuggestion, sendDisabled: await send.isDisabled().catch(() => null) };
    console.log(`[S14] AI after suggestion tap: ${JSON.stringify(report.aiAfterSuggestionTap)}`);
    await shot(page, "01b-ai-suggestion-tapped.png");
    note(afterSuggestion === "Add music", `AI suggestion tap fills draft (value=${JSON.stringify(afterSuggestion)})`);

    // Type the brief's message (real touch tap to focus + keyboard typing), do not send yet.
    await ta.tap();
    await page.keyboard.press("Control+A");
    await page.keyboard.type("add a title");
    await page.waitForTimeout(400);
    const typedValue = await ta.inputValue().catch(() => null);
    report.aiTyped = {
      textareaValue: typedValue,
      sendAriaLabel: await send.getAttribute("aria-label"),
      sendDisabled: await send.isDisabled().catch(() => null),
      micDisabled: await mic.isDisabled().catch(() => null),
      micAriaLabel: await mic.getAttribute("aria-label"),
    };
    console.log(`[S14] AI typed: ${JSON.stringify(report.aiTyped)}`);
    await shot(page, "01c-ai-sheet-typed.png");
    note(typedValue === "add a title", `AI typed message (value=${JSON.stringify(typedValue)})`);
    note(report.aiTyped.sendDisabled === false, `AI Send enabled after typing (disabled=${report.aiTyped.sendDisabled})`);

    // Send ONCE: default connection has no API key, so the guard error must
    // appear locally with no network call (externalRequests proves it).
    await send.click();
    await page.waitForTimeout(1_800);
    const alertText = await page.locator(".mobile-ai-sheet [role='alert']").first().innerText().catch(() => null);
    report.aiAfterSend = {
      ariaLabel: await send.getAttribute("aria-label").catch(() => null),
      textareaValue: await ta.inputValue().catch(() => null),
      alertText: alertText?.replace(/\s+/g, " ").trim() ?? null,
      sheetTextHasUserMessage: (await page.locator(".mobile-ai-sheet").innerText().catch(() => "")).includes("add a title"),
      externalRequestsSoFar: [...externalRequests],
    };
    console.log(`[S14] AI after send: ${JSON.stringify(report.aiAfterSend)}`);
    await shot(page, "01d-ai-sheet-after-send.png");
    note(Boolean(report.aiAfterSend.alertText), `AI send-once shows an honest error/no-config card (alert=${JSON.stringify(report.aiAfterSend.alertText)})`);
    note(externalRequests.length === 0, `AI send-once made no external network request (external=${JSON.stringify(externalRequests)})`);

    // Keyboard/focus: tap the field again and record visualViewport adjustments.
    await ta.tap();
    await page.waitForTimeout(700);
    report.aiKeyboard = await keyboardMetrics(page, ".mobile-ai-sheet", ".mobile-ai-input textarea");
    console.log(`[S14] AI keyboard metrics: ${JSON.stringify(report.aiKeyboard)}`);
    await shot(page, "01e-ai-keyboard-focus.png");
    note(report.aiKeyboard.activeAriaLabel === "Describe an edit", `AI field focused (active=${report.aiKeyboard.activeAriaLabel})`);

    // Close, verify gone, reopen, verify back.
    await page.getByRole("button", { name: "Close AI assist" }).click();
    waitDialogHidden(aiDialog);
    await page.waitForTimeout(600);
    await shot(page, "01f-ai-closed-editor.png");
    note((await aiDialog.count()) === 0, `AI sheet closed via Close AI assist (dialog count=${await aiDialog.count()})`);

    await page.locator(".mobile-editor-ai").click();
    await expect(aiDialog).toBeVisible({ timeout: 15_000 });
    await page.waitForTimeout(900);
    report.aiReopened = {
      textareaValue: await page.locator(".mobile-ai-input textarea").inputValue().catch(() => null),
      alertStillVisible: await page.locator(".mobile-ai-sheet [role='alert']").first().isVisible().catch(() => false),
    };
    console.log(`[S14] AI reopened: ${JSON.stringify(report.aiReopened)}`);
    await shot(page, "01g-ai-sheet-reopened.png");
    note(true, "AI sheet reopened via header AI button");

    await page.getByRole("button", { name: "Close AI assist" }).click();
    waitDialogHidden(aiDialog);
    await page.waitForTimeout(500);
  } catch (err) {
    failures.push(`AI section: ${err instanceof Error ? err.message.split("\n")[0] : String(err)}`);
    console.log(`[S14] AI section error: ${err instanceof Error ? err.message.split("\n")[0] : String(err)}`);
    await shot(page, "01z-ai-section-error.png").catch(() => undefined);
    await page.keyboard.press("Escape").catch(() => undefined);
    await page.waitForTimeout(500);
  }

  // ================= CAPTIONS SHEET =================
  try {
    await page.getByRole("button", { name: "Captions" }).first().click();
    await expect(captionsDialog).toBeVisible({ timeout: 15_000 });
    await expect(page.locator(".mobile-caption-sheet")).toBeVisible();
    await page.waitForTimeout(900);
    await shot(page, "02-captions-sheet.png");

    const cap: Record<string, unknown> = {};
    cap.modes = await controls(page, ".mobile-caption-modes", "button");
    cap.styles = await controls(page, ".mobile-caption-styles", ".mobile-caption-style");
    cap.switches = await controls(page, ".mobile-caption-content", '[role="switch"]');
    cap.languageButton = await controls(page, ".mobile-caption-content", ".mobile-caption-language");
    const primary = page.locator(".mobile-caption-primary").first();
    cap.primaryAuto = {
      text: (await primary.innerText().catch(() => "")).replace(/\s+/g, " ").trim(),
      disabled: await primary.isDisabled().catch(() => null),
    };
    cap.cancelPresent = await page.locator(".mobile-caption-sheet").getByRole("button", { name: "Cancel" }).count();
    cap.statusText = (await page.locator(".mobile-caption-sheet").innerText().catch(() => "")).replace(/\s+/g, " ").trim().slice(0, 600);
    cap.sheetBox = await rectOf(page, ".mobile-caption-sheet");
    cap.primaryBox = await rectOf(page, ".mobile-caption-primary", ".mobile-caption-sheet");
    report.captionsAutoInitial = cap;
    console.log(`[S14] Captions auto initial: ${JSON.stringify(cap)}`);
    note(cap.primaryAuto.disabled === true, `Captions Auto primary disabled on empty project (text=${JSON.stringify(cap.primaryAuto.text)} disabled=${cap.primaryAuto.disabled})`);

    // Real interactions: style preset + a switch toggle (no network, no model).
    const beforeStyle = await page.locator(".mobile-caption-style[aria-pressed='true']").first().getAttribute("aria-pressed").catch(() => null);
    await page.locator(".mobile-caption-style", { hasText: "Pop" }).click();
    await page.waitForTimeout(400);
    const popPressed = await page.locator(".mobile-caption-style", { hasText: "Pop" }).getAttribute("aria-pressed").catch(() => null);
    report.captionsStyleToggle = { pressedBefore: beforeStyle, popPressedAfter: popPressed, stylesAfter: await controls(page, ".mobile-caption-styles", ".mobile-caption-style") };
    console.log(`[S14] Captions style toggle: ${JSON.stringify(report.captionsStyleToggle)}`);
    note(popPressed === "true", `Captions style Pop aria-pressed after tap (=${popPressed})`);

    const fillerSwitch = page.locator(".mobile-caption-sheet").getByRole("switch", { name: /Remove filler/ });
    const fillerBefore = await fillerSwitch.getAttribute("data-state").catch(() => null);
    await fillerSwitch.click().catch(() => undefined);
    await page.waitForTimeout(400);
    const fillerAfter = await fillerSwitch.getAttribute("data-state").catch(() => null);
    report.captionsSwitchToggle = { fillerBefore, fillerAfter };
    console.log(`[S14] Captions switch toggle: ${JSON.stringify(report.captionsSwitchToggle)}`);
    note(fillerBefore !== fillerAfter && fillerAfter !== null, `Captions filler switch flips (before=${fillerBefore} after=${fillerAfter})`);
    await shot(page, "02b-captions-auto-after-style-toggle.png");

    // Language/model popover: open, record selects + model status + Download
    // button text. Download is deliberately NOT clicked (~760 MB default).
    await page.locator(".mobile-caption-language").click();
    await page.waitForTimeout(700);
    const popVisible = await page.locator(".mobile-caption-options").first().isVisible().catch(() => false);
    const pop: Record<string, unknown> = { popoverVisible: popVisible };
    if (popVisible) {
      pop.captionLanguageTriggerText = (await page.locator("[aria-label='Caption language']").innerText().catch(() => "")).replace(/\s+/g, " ").trim();
      pop.captionModelTriggerText = (await page.locator("[aria-label='Local caption model']").innerText().catch(() => "")).replace(/\s+/g, " ").trim();
      pop.maxWordsTriggerText = (await page.locator("[aria-label='Maximum words per caption']").innerText().catch(() => "")).replace(/\s+/g, " ").trim();
      pop.captionStyleTriggerText = (await page.locator("[aria-label='Caption style']").innerText().catch(() => "")).replace(/\s+/g, " ").trim();
      pop.text = (await page.locator(".mobile-caption-options").innerText().catch(() => "")).replace(/\s+/g, " ").trim().slice(0, 600);
      const dl = page.locator(".mobile-caption-options").getByRole("button", { name: /Download/ }).first();
      pop.downloadButtonText = (await dl.innerText().catch(() => "")).replace(/\s+/g, " ").trim();
      pop.downloadButtonDisabled = await dl.isDisabled().catch(() => null);
      pop.downloadClicked = false;
    }
    report.captionsPopover = pop;
    console.log(`[S14] Captions popover: ${JSON.stringify(pop)}`);
    await shot(page, "02c-captions-language-model-popover.png");
    note(popVisible, "Captions language/model popover opens");
    note(externalRequests.length === 0, `Captions popover opened with no download/network (external=${JSON.stringify(externalRequests)})`);

    // Close popover by re-tapping its trigger (Escape could also close the dialog).
    await page.locator(".mobile-caption-language").click();
    await page.waitForTimeout(600);
    if (!(await captionsDialog.isVisible().catch(() => false))) {
      console.log("[S14] captions dialog closed while closing popover; reopening via dock");
      report.captionsPopoverCloseNote = "dialog_closed_by_popover_close; reopened via dock";
      await page.getByRole("button", { name: "Captions" }).first().click();
      await expect(captionsDialog).toBeVisible({ timeout: 15_000 });
      await page.waitForTimeout(600);
    } else {
      report.captionsPopoverCloseNote = "dialog_stayed_open";
    }

    // Manual mode.
    await page.locator(".mobile-caption-sheet").getByRole("button", { name: "Manual", exact: true }).click();
    await page.waitForTimeout(600);
    const manualTa = page.locator(".mobile-caption-sheet textarea[aria-label='Manual caption text']");
    await expect(manualTa).toBeVisible({ timeout: 10_000 });
    const addBtn = page.locator(".mobile-caption-sheet").getByRole("button", { name: "Add caption at playhead" });
    report.captionsManualInitial = {
      modes: await controls(page, ".mobile-caption-modes", "button"),
      textareaPlaceholder: await manualTa.getAttribute("placeholder"),
      textareaDisabled: await manualTa.isDisabled().catch(() => null),
      addText: (await addBtn.innerText().catch(() => "")).replace(/\s+/g, " ").trim(),
      addDisabled: await addBtn.isDisabled().catch(() => null),
    };
    console.log(`[S14] Captions manual initial: ${JSON.stringify(report.captionsManualInitial)}`);
    await shot(page, "02d-captions-manual.png");
    note(report.captionsManualInitial.addDisabled === true, `Manual Add disabled when draft empty (disabled=${report.captionsManualInitial.addDisabled})`);

    // Keyboard/focus on the manual field, then type real text.
    await manualTa.tap();
    await page.waitForTimeout(700);
    report.captionsKeyboard = await keyboardMetrics(page, ".mobile-caption-sheet", ".mobile-caption-sheet textarea[aria-label='Manual caption text']");
    console.log(`[S14] Captions keyboard metrics: ${JSON.stringify(report.captionsKeyboard)}`);
    await shot(page, "02e-captions-manual-keyboard-focus.png");
    note(report.captionsKeyboard.activeAriaLabel === "Manual caption text", `Manual caption field focused (active=${report.captionsKeyboard.activeAriaLabel})`);

    await page.keyboard.type("Hello from S14 manual caption");
    await page.waitForTimeout(400);
    report.captionsManualTyped = {
      textareaValue: await manualTa.inputValue().catch(() => null),
      addDisabled: await addBtn.isDisabled().catch(() => null),
    };
    console.log(`[S14] Captions manual typed: ${JSON.stringify(report.captionsManualTyped)}`);
    await shot(page, "02f-captions-manual-typed.png");
    note(report.captionsManualTyped.textareaValue === "Hello from S14 manual caption", `Manual caption typed (value=${JSON.stringify(report.captionsManualTyped.textareaValue)})`);
    note(report.captionsManualTyped.addDisabled === false, `Manual Add enabled after typing (disabled=${report.captionsManualTyped.addDisabled})`);

    // Click Add once: a manual subtitle at the playhead in this empty project.
    await addBtn.click();
    await page.waitForTimeout(1_500);
    const sheetTextAfterAdd = (await page.locator(".mobile-caption-sheet").innerText().catch(() => "")).replace(/\s+/g, " ");
    const fieldValuesAfterAdd = await page.evaluate(() =>
      Array.from(document.querySelectorAll(".mobile-caption-sheet textarea, .mobile-caption-sheet input")).map((el) => (el as HTMLTextAreaElement).value),
    ).catch(() => [] as string[]);
    report.captionsManualAfterAdd = {
      textareaValue: await manualTa.inputValue().catch(() => null),
      addDisabled: await addBtn.isDisabled().catch(() => null),
      addText: (await addBtn.innerText().catch(() => "")).replace(/\s+/g, " ").trim(),
      alertText: (await page.locator(".mobile-caption-sheet [role='alert']").first().innerText().catch(() => null))?.replace(/\s+/g, " ").trim() ?? null,
      sheetTextContainsTypedCaption: sheetTextAfterAdd.includes("Hello from S14 manual caption"),
      fieldValues: fieldValuesAfterAdd,
    };
    console.log(`[S14] Captions manual after Add: ${JSON.stringify(report.captionsManualAfterAdd)}`);
    await shot(page, "02g-captions-manual-added.png");
    note(report.captionsManualAfterAdd.textareaValue === "", `Manual Add clears draft (value=${JSON.stringify(report.captionsManualAfterAdd.textareaValue)} alert=${JSON.stringify(report.captionsManualAfterAdd.alertText)})`);

    // Close captions sheet.
    await page.getByRole("button", { name: "Close captions" }).click();
    waitDialogHidden(captionsDialog);
    await page.waitForTimeout(600);
    await shot(page, "03-editor-after-captions.png");
    note((await captionsDialog.count()) === 0, `Captions sheet closed via Close captions (dialog count=${await captionsDialog.count()})`);
  } catch (err) {
    failures.push(`Captions section: ${err instanceof Error ? err.message.split("\n")[0] : String(err)}`);
    console.log(`[S14] Captions section error: ${err instanceof Error ? err.message.split("\n")[0] : String(err)}`);
    await shot(page, "02z-captions-section-error.png").catch(() => undefined);
    await page.keyboard.press("Escape").catch(() => undefined);
    await page.waitForTimeout(500);
  }

  report.externalRequests = externalRequests;
  report.viewport = await page.evaluate(() => ({ w: window.innerWidth, h: window.innerHeight, ua: navigator.userAgent })).catch(() => null);
  writeFileSync(join(OUT_DIR, "report.json"), JSON.stringify(report, null, 2));
  console.log(`[S14] REPORT failures=${JSON.stringify(failures)}`);
  console.log(`[S14] external requests=${JSON.stringify(externalRequests)}`);

  async function waitDialogHidden(loc: ReturnType<typeof page.getByRole>) {
    await expect(loc).toBeHidden({ timeout: 10_000 }).catch(() => undefined);
  }

  expect(failures, `S14 failures:\n${failures.join("\n")}`).toEqual([]);
});
