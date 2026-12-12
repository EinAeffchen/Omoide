// Runs against a built Dioxus frontend served by an isolated omoide-server.
// Chrome uses a fresh temporary browser context, never a personal profile.
import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const { chromium } = await import(process.env.PLAYWRIGHT_MODULE || "playwright");
const base = process.env.OMOIDE_WEB_TEST_URL || "http://127.0.0.1:8136";
const output = path.resolve(process.env.OMOIDE_WEB_TEST_OUTPUT || fileURLToPath(new URL("../../../../../out/web-smoke/p5-2/browser", import.meta.url)));
const release = process.env.OMOIDE_WEB_TEST_RELEASE === "1";
await mkdir(output, { recursive: true });
const browser = await chromium.launch({ channel: "chrome", headless: process.env.HEADED !== "1" });
const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
const page = await context.newPage();
page.setDefaultTimeout(10000);
const errors = [];
page.on("pageerror", error => errors.push(error.message));
const results = [];
async function check(name, action) {
  try { await action(); results.push({ name, status: "passed" }); console.log(`PASS ${name}`); }
  catch (error) {
    results.push({ name, status: "failed", error: error.stack || String(error) });
    console.error(`FAIL ${name}: ${error.message}`);
    await page.screenshot({ path: path.join(output, `failure-${results.length}.png`), fullPage: true });
  }
}
async function demo() {
  await page.goto(`${base}/_ui`);
  await page.getByRole("heading", { name: "UI components", exact: true }).waitFor();
}
const text = value => page.getByText(value, { exact: true });
try {
  await check("root bookmarks, assets, and shell", async () => {
    await page.goto(`${base}/images`);
    await page.getByRole("heading", { name: "Images", exact: true }).waitFor();
    if (release) { assert.equal(await page.getByRole("link", { name: "UI components", exact: true }).count(), 0); await demo(); }
    else await page.getByRole("link", { name: "UI components", exact: true }).click();
    await page.getByRole("heading", { name: "UI components", exact: true }).waitFor();
    assert.equal(new URL(page.url()).pathname, "/_ui");
    assert.equal(await page.locator(".brand img").first().evaluate(el => el.complete && el.naturalWidth > 0), true);
    const styles = await page.locator(".ui-card").first().evaluate(el => getComputedStyle(el).borderRadius);
    assert.equal(styles, "16px");
    const ids = await page.locator("[id]").evaluateAll(elements => elements.map(el => el.id));
    assert.equal(new Set(ids).size, ids.length, "duplicate DOM ids");
    await page.screenshot({ path: path.join(output, "desktop-dark.png"), fullPage: true });
  });
  await check("buttons, loading, validation, select, switch, slider", async () => {
    await demo();
    await page.getByRole("button", { name: "Primary", exact: true }).click();
    assert.equal(await text("Button clicks: 1").isVisible(), true);
    assert.equal(await page.getByRole("button", { name: "Disabled", exact: true }).isDisabled(), true);
    await page.getByRole("switch", { name: "Show button loading state" }).check();
    assert.equal(await page.getByRole("button", { name: "Save changes" }).isDisabled(), true);
    await page.getByRole("textbox", { name: "Album title", exact: true }).fill("");
    assert.equal(await text("Enter an album title.").isVisible(), true);
    await page.getByRole("textbox", { name: "Album title", exact: true }).fill("Chrome album");
    await page.getByLabel("Sort order").selectOption("latest");
    await page.getByRole("switch", { name: "Include videos" }).uncheck();
    assert.equal(await text("Sort: latest · Include videos: false").isVisible(), true);
    await page.getByRole("slider", { name: "Threshold" }).press("End");
    assert.equal(await page.getByRole("slider", { name: "Threshold" }).inputValue(), "100");
    assert.equal(await page.getByRole("progressbar", { name: "Sample processing progress" }).getAttribute("aria-valuenow"), "100");
    assert.equal(await page.getByRole("progressbar", { name: "Waiting for sample processing" }).getAttribute("aria-valuenow"), null);
  });
  await check("keyboard autocomplete, tag creation, and chip removal", async () => {
    await demo();
    const input = page.getByRole("combobox", { name: "Add a tag" });
    await input.fill("Be"); await input.press("Enter");
    assert.equal(await page.getByRole("button", { name: "Remove Beach" }).isVisible(), true);
    await input.fill("Chrome tag"); await input.press("Enter");
    await page.getByRole("button", { name: "Remove Chrome tag" }).click();
    assert.equal(await page.getByRole("button", { name: "Remove Chrome tag" }).count(), 0);
    await input.fill("日本"); await input.press("Enter");
    assert.equal(await page.getByRole("button", { name: "Remove 日本" }).isVisible(), true);
    await input.fill("No match"); await input.press("Escape");
    assert.equal(await input.getAttribute("aria-expanded"), "false");
  });
  await check("tabs support arrows, Home, End, and disabled tabs", async () => {
    await demo();
    const summary = page.getByRole("tab", { name: "Summary", exact: true });
    const details = page.getByRole("tab", { name: "Details", exact: true });
    await summary.focus(); await summary.press("ArrowLeft");
    assert.equal(await details.getAttribute("aria-selected"), "true");
    assert.equal(await text("Camera information and capture details.").isVisible(), true);
    assert.equal(await text("A summary of your selected media.").isVisible(), false);
    await details.press("Home"); assert.equal(await summary.getAttribute("aria-selected"), "true");
    await summary.press("End"); assert.equal(await details.getAttribute("aria-selected"), "true");
    assert.equal(await page.getByRole("tab", { name: "Disabled", exact: true }).isDisabled(), true);
  });
  await check("modal focus, Escape, backdrop, confirmation, and drawer", async () => {
    await demo();
    const trigger = page.getByRole("button", { name: "Preview dialog", exact: true });
    await trigger.click();
    const dialog = page.getByRole("dialog", { name: "Edit sample album" });
    await dialog.waitFor();
    assert.equal(await page.locator(":focus").getAttribute("aria-label"), "Close dialog");
    await page.keyboard.press("Shift+Tab");
    assert.equal((await page.locator(":focus").innerText()).trim(), "Save album");
    await page.keyboard.press("Tab");
    assert.equal(await page.locator(":focus").getAttribute("aria-label"), "Close dialog");
    await page.keyboard.press("Escape"); await dialog.waitFor({ state: "hidden" });
    assert.equal(await trigger.evaluate(el => el === document.activeElement), true);
    await trigger.click(); await dialog.waitFor();
    await page.mouse.click(8, 8); await dialog.waitFor({ state: "hidden" });
    await page.getByRole("button", { name: "Confirm action", exact: true }).click();
    await page.getByRole("button", { name: "Confirm sample", exact: true }).click();
    assert.equal(await text("Sample action confirmed").isVisible(), true);
    await page.getByRole("button", { name: "Open drawer", exact: true }).click();
    await page.getByRole("dialog", { name: "Sample drawer" }).waitFor();
    await page.keyboard.press("Escape");
    assert.equal(await page.getByRole("dialog", { name: "Sample drawer" }).isVisible(), false);
  });
  await check("menu keyboard navigation and focus return", async () => {
    await demo();
    const trigger = page.getByRole("button", { name: "Sample actions", exact: true });
    await trigger.click(); await page.getByRole("menu", { name: "Sample actions" }).waitFor();
    await page.waitForFunction(() => document.activeElement?.textContent.trim() === "View details");
    assert.equal((await page.locator(":focus").innerText()).trim(), "View details");
    await page.keyboard.press("ArrowDown"); await page.keyboard.press("Enter");
    assert.equal(await text("Selected: select").isVisible(), true);
    assert.equal(await page.getByRole("menu", { name: "Sample actions" }).isVisible(), false);
    assert.equal(await trigger.evaluate(el => el === document.activeElement), true);
    await trigger.press("ArrowDown"); await page.keyboard.press("Escape");
    await page.waitForFunction(() => [...document.querySelectorAll('button[aria-haspopup="menu"]')].some(button => button.textContent === "Sample actions" && button.getAttribute("aria-expanded") === "false"));
    assert.equal(await trigger.getAttribute("aria-expanded"), "false");
  });
  await check("toasts, snackbar action, tooltip, and dismissal", async () => {
    await demo();
    await page.getByRole("button", { name: "Show success toast" }).click();
    assert.equal(await text("Sample album saved.").isVisible(), true);
    await page.getByRole("button", { name: "Show error toast" }).click();
    assert.equal(await text("Sample import could not finish. Try again.").isVisible(), true);
    await page.getByRole("button", { name: "Undo", exact: true }).click();
    assert.equal(await text("Sample action undone.").isVisible(), true);
    assert.equal(await text("This is an inline snackbar.").count(), 0);
    await page.locator(".ui-tooltip-wrap").focus();
    assert.equal(await page.getByRole("tooltip").isVisible(), true);
    await page.keyboard.press("Escape");
    assert.equal(await page.getByRole("tooltip").isVisible(), false);
    await page.getByRole("button", { name: "Preview dialog", exact: true }).focus();
    assert.equal(await page.getByRole("tooltip").isVisible(), false);
    while (await page.getByRole("button", { name: "Dismiss notification" }).count()) {
      await page.getByRole("button", { name: "Dismiss notification" }).first().click();
    }
  });
  await check("infinite visibility loading, error, retry, and exhaustion", async () => {
    await demo();
    await page.getByRole("switch", { name: "Simulate a request error" }).check();
    await page.getByRole("button", { name: "Reset list", exact: true }).click();
    await page.getByText("The sample request failed.", { exact: false }).waitFor();
    await page.getByRole("switch", { name: "Simulate a request error" }).uncheck();
    await page.getByRole("button", { name: "Try again", exact: true }).click();
    for (let i = 0; i < 5 && !(await text("All 32 items loaded").isVisible()); i++) {
      const count = await page.locator(".ui-sample-item").count();
      // Visibility loading may replace the button while Playwright scrolls to
      // click it. Dispatch the fallback click in one DOM turn and wait for
      // progress from either the pending visibility request or this click.
      await page.getByRole("button", { name: "Load more", exact: true }).evaluateAll(buttons => {
        const button = buttons[0];
        if (button && !button.disabled) button.click();
      });
      await page.waitForFunction(previous => document.querySelectorAll(".ui-sample-item").length > previous
        || document.body.textContent.includes("All 32 items loaded"), count);
    }
    assert.equal(await text("All 32 items loaded").isVisible(), true);
    assert.equal(await page.locator(".ui-sample-item").count(), 32);
  });
  await check("theme persistence and narrow Chrome viewport", async () => {
    await demo();
    await page.getByRole("button", { name: "Switch to light theme" }).click();
    await page.reload(); await page.getByRole("heading", { name: "UI components", exact: true }).waitFor();
    assert.equal(await page.locator("html").getAttribute("data-theme"), "light");
    await page.screenshot({ path: path.join(output, "desktop-light.png"), fullPage: true });
    await page.setViewportSize({ width: 390, height: 844 });
    await page.emulateMedia({ reducedMotion: "reduce" });
    assert.equal(await page.locator(".ui-skeleton").first().evaluate(el => getComputedStyle(el).animationName), "none");
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, "horizontal overflow");
    await page.getByRole("button", { name: "Open navigation" }).click();
    const navigation = page.getByRole("dialog", { name: "Navigation", exact: true });
    await navigation.waitFor();
    await navigation.getByRole("link", { name: "Images", exact: true }).click();
    await page.getByRole("heading", { name: "Images", exact: true }).waitFor();
    assert.equal(await navigation.isVisible(), false);
    assert.equal(new URL(page.url()).pathname, "/images");
    await page.getByRole("button", { name: "Open navigation" }).click();
    if (release) { assert.equal(await navigation.getByRole("link", { name: "UI components", exact: true }).count(), 0); await page.keyboard.press("Escape"); await demo(); }
    else await navigation.getByRole("link", { name: "UI components", exact: true }).click();
    await page.getByRole("heading", { name: "UI components", exact: true }).waitFor();
    await page.screenshot({ path: path.join(output, "mobile-light.png"), fullPage: true });
  });
  assert.equal(errors.length, 0, `Browser errors: ${errors.join("; ")}`);
} finally {
  const report = { browser: await browser.version(), base, results, errors };
  await writeFile(path.join(output, "report.json"), JSON.stringify(report, null, 2) + "\n");
  console.log(JSON.stringify({ browser: report.browser, passed: results.filter(r => r.status === "passed").length, total: results.length, errors }));
  await browser.close();
}
if (results.some(result => result.status === "failed")) process.exitCode = 1;
