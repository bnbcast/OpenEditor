import { expect, test, type Page } from "@playwright/test";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

/**
 * S17 — DESKTOP AI CHAT panel screenshot audit.
 * Seeding: empty Horizontal project (ai-connection-states.spec.ts pattern), chat opened from
 * the rail ("AI Editor chat"). No e2e-hook seeding: the fake provider is configured through the
 * REAL "Connect your AI" dialog (Custom / OpenAI-compatible, http://localhost:9911/v1,
 * model "Fixture model" — the same fixture values as ChatPanel.test.tsx) and the browser
 * network layer intercepts that localhost endpoint with a canned OpenAI chat.completion.
 * Exactly ONE chat message is sent in the whole test.
 * Screenshots -> per-spec subdir under OPENREEL_E2E_SCREENSHOT_DIR
 * (default test-results/shots/17-ai-chat/).
 * NOTE: playwright.config.ts fallback-software only matches fallback-*.spec.ts, so this
 * shots-* spec runs 0 tests there; it must run under --project=gpu (see S05 spec note).
 */

const OUT = join(process.env.OPENREEL_E2E_SCREENSHOT_DIR ?? join(process.cwd(), "test-results", "shots"), "17-ai-chat");
test.beforeAll(() => mkdirSync(OUT, { recursive: true }));

const FIXTURE_BASE = "http://localhost:9911/v1";
const FIXTURE_MODEL = "Fixture model";
const TYPED = "Say hello to the fixture";
const FIXTURE_REPLY = "Fixture reply: your edit request was received by the local fake provider.";

test.use({ viewport: { width: 1600, height: 900 } });

async function shot(page: Page, name: string): Promise<void> {
  await page.screenshot({ path: `${OUT}/${name}` });
  console.log(`[S17] screenshot ${name}`);
}

async function panelShot(page: Page, name: string): Promise<void> {
  await page.locator('[data-tour="ai-chat"]').screenshot({ path: `${OUT}/${name}` });
  console.log(`[S17] panel screenshot ${name}`);
}

/** Every button/input inside the chat panel, transcribed from the live DOM. */
async function chatInventory(page: Page) {
  return page.evaluate(() => {
    const root = document.querySelector('[data-tour="ai-chat"]');
    const clean = (s: string | null | undefined) => (s ?? "").replace(/\s+/g, " ").trim();
    const buttons = root
      ? Array.from(root.querySelectorAll("button")).map((b) => ({
          label: clean(b.getAttribute("aria-label") || b.textContent),
          title: clean(b.getAttribute("title")),
          disabled: (b as HTMLButtonElement).disabled,
          pressed: b.getAttribute("aria-pressed"),
        }))
      : [];
    const fields = root
      ? Array.from(root.querySelectorAll("input, textarea, select")).map((el) => ({
          tag: el.tagName.toLowerCase(),
          ariaLabel: clean(el.getAttribute("aria-label")),
          placeholder: clean(el.getAttribute("placeholder")),
          value: (el as HTMLInputElement).value,
        }))
      : [];
    const attachMic = buttons.filter((b) => /attach|microphone|mic\b|upload|paperclip|record voice/i.test(b.label + " " + b.title));
    return {
      panelExists: !!root,
      panelText: clean(root?.textContent).slice(0, 1200),
      buttons,
      fields,
      attachOrMicButtons: attachMic,
      placeholder: root?.querySelector("textarea")?.getAttribute("placeholder") ?? null,
    };
  });
}

test("S17 AI chat panel: unconfigured, settings cancel, fixture provider, chip fill, one send, history, close/reopen", async ({ page }) => {
  test.setTimeout(300_000);
  const findings: Record<string, unknown> = {};

  // Intercept the fake compatible provider before anything can call it.
  let providerRequests = 0;
  const bodies: Array<Record<string, unknown>> = [];
  await page.route("http://localhost:9911/**", async (route) => {
    const req = route.request();
    providerRequests += 1;
    let body: unknown = null;
    try { body = req.postDataJSON(); } catch { body = req.postData(); }
    bodies.push({ method: req.method(), url: req.url(), body });
    console.log(`[S17] fixture-provider request #${providerRequests} ${req.method()} ${req.url()}`);
    const headers = {
      "Access-Control-Allow-Origin": "*",
      "Access-Control-Allow-Headers": "*",
      "Access-Control-Allow-Methods": "*",
      "Content-Type": "application/json",
    };
    if (req.method() === "OPTIONS") {
      await route.fulfill({ status: 204, headers });
      return;
    }
    await route.fulfill({
      status: 200,
      headers,
      body: JSON.stringify({
        choices: [{ message: { role: "assistant", content: FIXTURE_REPLY }, finish_reason: "stop" }],
        usage: { prompt_tokens: 12, completion_tokens: 9 },
      }),
    });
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
  await page.waitForTimeout(900);

  // ---- 1. Open AI chat panel, unconfigured ---------------------------------
  await page.getByRole("button", { name: "AI Editor chat" }).first().click();
  const panel = page.locator('[data-tour="ai-chat"]');
  await expect(panel).toBeVisible({ timeout: 15_000 });
  await expect(panel.getByText("Assistant", { exact: true })).toBeVisible();
  const pill = page.getByRole("button", { name: "No model connected" });
  await expect(pill).toBeVisible();
  await expect(panel.getByText("Edit by chatting")).toBeVisible();
  await expect(panel.getByRole("button", { name: "Connect a model" })).toBeVisible();
  const inv1 = await chatInventory(page);
  findings.unconfigured = inv1;
  console.log("[S17] unconfigured inventory:", JSON.stringify(inv1));
  const composer = page.getByLabel("AI edit request");
  const send = page.getByRole("button", { name: "Send" });
  await expect(send).toBeDisabled();
  console.log(`[S17] send title (no model): ${await send.getAttribute("title")}`);
  await shot(page, "01-chat.png");
  await panelShot(page, "01-chat-panel.png");

  // ---- 2. Type (do not send), screenshot, clear -----------------------------
  await composer.fill("Add captions to my video");
  await expect(composer).toHaveValue("Add captions to my video");
  await expect(send).toBeDisabled(); // still no model connected
  console.log(`[S17] send title (typed, no model): ${await send.getAttribute("title")}`);
  await shot(page, "02-typed-unsent.png");
  await composer.fill("");
  await expect(composer).toHaveValue("");
  console.log("[S17] typed text cleared; value=''");

  // ---- 3. Settings / API-key entry inside chat: open, mask, Cancel ----------
  await pill.click();
  const dialog = page.locator(".workspace-ai-connect");
  await expect(dialog).toBeVisible({ timeout: 15_000 });
  await expect(dialog.getByText("Connect your AI")).toBeVisible();
  const keyInput = page.getByLabel("Session API key");
  await expect(keyInput).toBeVisible();
  const keyTypeBefore = await keyInput.getAttribute("type");
  const transcription = page.getByLabel("Transcription engine");
  console.log(`[S17] dialog key type=${keyTypeBefore} transcription="${await transcription.textContent()}"; model combobox="${await page.getByLabel("AI editing model").textContent()}"`);
  await shot(page, "03-settings-dialog.png");

  await keyInput.fill("sk-fixture-FAKE-KEY-not-real-1234");
  await expect(keyInput).toHaveAttribute("type", "password");
  console.log(`[S17] key still type=${await keyInput.getAttribute("type")} after typing (masked)`);
  await shot(page, "04-settings-key-masked.png");
  await page.getByRole("button", { name: "Show API key" }).click();
  await expect(keyInput).toHaveAttribute("type", "text");
  await shot(page, "04b-settings-key-revealed.png");
  await page.getByRole("button", { name: "Hide API key" }).click();
  await expect(keyInput).toHaveAttribute("type", "password");

  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("button", { name: "No model connected" })).toBeVisible();
  console.log("[S17] Cancel clicked: dialog closed, provider pill still 'No model connected' (fake key NOT saved)");

  // ---- 4. Configure the fake fixture provider through the real dialog ------
  await pill.click();
  await expect(dialog).toBeVisible({ timeout: 15_000 });
  await page.locator(".workspace-ai-providers button").filter({ hasText: "OpenAI-compatible URL" }).click();
  await page.waitForTimeout(400);
  const baseUrl = page.getByLabel("AI base URL");
  await expect(baseUrl).toBeVisible();
  await baseUrl.fill(FIXTURE_BASE);
  await page.getByLabel("AI editing model").click();
  const modelInput = page.getByLabel("AI model ID");
  await expect(modelInput).toBeVisible();
  await modelInput.fill(FIXTURE_MODEL);
  await shot(page, "05-settings-model-popover.png");
  await page.getByRole("button", { name: "Done", exact: true }).click();
  await page.waitForTimeout(300);
  console.log(`[S17] configured draft baseUrl=${await baseUrl.inputValue()} model combobox="${await page.getByLabel("AI editing model").textContent()}" key="${await keyInput.inputValue()}"`);
  await shot(page, "05b-settings-fixture-configured.png");
  await dialog.getByRole("button", { name: "Connect and start" }).click();
  await expect(dialog).toBeHidden();
  const readyPill = page.getByRole("button", { name: new RegExp(FIXTURE_MODEL) });
  await expect(readyPill).toBeVisible({ timeout: 15_000 });
  console.log(`[S17] provider pill after connect: aria-label="${await readyPill.getAttribute("aria-label")}" text="${(await readyPill.textContent())?.replace(/\s+/g, " ").trim()}"`);
  // Starter chips appear in the empty state once a model is ready (ChatPanel.test.tsx behaviour).
  for (const chip of [
    "Cut these into a 30-second highlight with a title and smooth transitions",
    "Make a 9:16 version with a title card",
    "Even out the volume and add fade in and out",
    "List everything currently on my timeline",
  ]) {
    await expect(panel.getByRole("button", { name: chip })).toBeVisible();
  }
  const inv2 = await chatInventory(page);
  findings.configured = inv2;
  console.log("[S17] configured inventory:", JSON.stringify(inv2));
  await shot(page, "06-configured-chat.png");

  // ---- 5. Suggestion (composer) chip click: fills, does not send ------------
  await panel.getByRole("button", { name: "Balance audio", exact: true }).click();
  await expect(composer).toHaveValue("Balance audio");
  const logTextAfterChip = await page.getByRole("log", { name: "AI conversation and edit results" }).innerText();
  console.log(`[S17] composer chip 'Balance audio' -> textarea="${await composer.inputValue()}", chat log now="${logTextAfterChip.replace(/\s+/g, " ").trim().slice(0, 200)}", providerRequests=${providerRequests}`);
  await shot(page, "07-composer-chip-fills.png");
  await composer.fill("");
  await expect(composer).toHaveValue("");

  // ---- 6. Send ONE short typed message --------------------------------------
  await composer.fill(TYPED);
  await expect(send).toBeEnabled();
  console.log(`[S17] send title (connected): ${await send.getAttribute("title")}`);
  await shot(page, "08-typed-ready-to-send.png");
  await send.click();
  // Scope to the conversation log: the composer textarea retains the draft after
  // send (ChatComposer restores it while send() awaits the runtime import), so a
  // panel-wide getByText(TYPED) is strict-mode ambiguous (log + textarea).
  await expect(page.getByRole("log", { name: "AI conversation and edit results" }).getByText(TYPED)).toBeVisible({ timeout: 15_000 });
  await expect(panel.getByText(FIXTURE_REPLY)).toBeVisible({ timeout: 20_000 });
  await page.waitForTimeout(600);
  console.log(`[S17] after send: providerRequests=${providerRequests} bodies=${JSON.stringify(bodies).slice(0, 800)}`);
  expect(providerRequests).toBe(1);
  const sentBody = bodies[0]?.body as { model?: string; messages?: Array<{ content?: unknown }> } | null;
  console.log(`[S17] sent model=${sentBody?.model} lastContent=${JSON.stringify(sentBody?.messages?.at(-1)?.content)}`);
  await shot(page, "09-send-result.png");
  await panelShot(page, "09-send-result-panel.png");

  // ---- 7. History area via Assistant actions --------------------------------
  await panel.getByRole("button", { name: "Assistant actions" }).click();
  await page.waitForTimeout(500);
  const historyItem = page.getByRole("menuitemcheckbox", { name: /Conversation history/ });
  await expect(historyItem).toBeVisible();
  console.log(`[S17] actions menu items: ${JSON.stringify(await page.getByRole("menuitem").allInnerTexts())}`);
  await shot(page, "10-actions-menu.png");
  await historyItem.click();
  await page.waitForTimeout(500);
  await expect(panel.getByText("Conversations", { exact: true })).toBeVisible();
  await expect(panel.getByText("Saved on this device for this project")).toBeVisible();
  // Scope to the history entry button (.workspace-chat-history, ChatHistoryPanel.tsx):
  // panel-wide getByText(TYPED) strict-matches history button + chat log + composer textarea.
  await expect(panel.locator(".workspace-chat-history").getByRole("button", { name: /Say hello to the fixture.*requests/ })).toBeVisible();
  console.log(`[S17] history panel visible; panelCroppedText="${(await panel.innerText()).replace(/\s+/g, " ").slice(0, 500)}"`);
  await shot(page, "11-history-panel.png");
  // Close history via the same menu checkbox.
  await panel.getByRole("button", { name: "Assistant actions" }).click();
  await page.waitForTimeout(400);
  await page.getByRole("menuitemcheckbox", { name: /Conversation history/ }).click();
  await page.waitForTimeout(400);
  await expect(panel.getByText("Conversations", { exact: true })).toBeHidden();

  // ---- 8. Close / reopen panel: conversation persists ------------------------
  await page.getByRole("button", { name: "AI Editor chat" }).first().click();
  await page.waitForTimeout(700);
  await expect(panel).toBeHidden();
  console.log("[S17] chat closed via rail toggle; panel hidden");
  await shot(page, "12-chat-closed.png");
  await page.getByRole("button", { name: "AI Editor chat" }).first().click();
  await expect(panel).toBeVisible({ timeout: 15_000 });
  // Scope to the conversation log: ChatPanel stays mounted while hidden, so the
  // composer draft (TYPED) survives close/reopen and a panel-wide getByText is ambiguous.
  await expect(page.getByRole("log", { name: "AI conversation and edit results" }).getByText(TYPED)).toBeVisible();
  await expect(panel.getByText(FIXTURE_REPLY)).toBeVisible();
  const inv3 = await chatInventory(page);
  findings.afterReopen = inv3;
  console.log("[S17] after reopen inventory:", JSON.stringify(inv3));
  await shot(page, "13-reopened-chat.png");
  await panelShot(page, "13-reopened-chat-panel.png");

  writeFileSync(`${OUT}/00-findings.json`, JSON.stringify({ findings, providerRequests, bodies }, null, 2));
});
