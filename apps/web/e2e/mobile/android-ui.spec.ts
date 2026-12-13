import { expect, test } from "@playwright/test";

/**
 * Capacitor/Android shell gate, under the "mobile-pixel" project only
 * (Pixel 7 device: Android UA, touch, 412px viewport; the desktop projects
 * ignore e2e/mobile/).
 *
 * The entry point (src/main.tsx) blocks mobile browsers with <MobileBlocker/>
 * unless Capacitor reports a native platform
 * (src/native/capacitor-bridge.ts: `Capacitor.getPlatform()` returning
 * "android"/"ios"). A native shell is the phone editor, so with the stub
 * below the app must reach MobileProjectHome (WelcomeScreen renders it when
 * usePhoneEditor()'s phone media query matches); without it, the plain
 * Android browser must still be sent to the store listings, as in
 * agent-visual-edit.spec.ts's 390x844 iPhone case.
 */

test("Capacitor Android stub bypasses the blocker and shows the mobile project home", async ({ page }) => {
  await page.addInitScript(() => {
    (window as any).Capacitor = {
      getPlatform: () => "android",
      isNativePlatform: () => true,
    };
  });
  await page.goto("/");

  // MobileProjectHome markers first, so the "blocker absent" checks below
  // cannot pass vacuously while the app is still loading:
  // <main class="mobile-project-home" data-platform="android"> (the platform
  // comes from the Android UA), its "Projects" heading, and the
  // "New project" button on the Projects tab.
  const home = page.locator(".mobile-project-home[data-platform='android']");
  await expect(home).toBeVisible();
  await expect(page.getByRole("heading", { name: "Projects", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: /New project/ })).toBeVisible();
  await expect(page.getByText("New project", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Learn" })).toBeVisible();

  // The mobile-web blocker (heading + store links) must not be there.
  await expect(page.getByRole("heading", { name: /Edit on a computer/ })).toHaveCount(0);
  await expect(page.getByRole("link", { name: "Google Play" })).toHaveCount(0);
  await expect(page.getByRole("link", { name: "App Store" })).toHaveCount(0);
});

test("plain Android browser without Capacitor still shows the mobile-web blocker", async ({ page }) => {
  // No Capacitor stub: the Pixel 7 project device supplies the Android UA,
  // touch and viewport, and the entry point must block this browser.
  await page.goto("/");

  await expect(page.getByRole("heading", { name: /Edit on a computer/ })).toBeVisible();
  await expect(page.getByRole("link", { name: "Google Play" })).toBeVisible();
  await expect(page.getByRole("link", { name: "App Store" })).toBeVisible();
  await expect(page.locator(".mobile-project-home")).toHaveCount(0);
  await expect(page.locator("canvas")).toHaveCount(0);
});
