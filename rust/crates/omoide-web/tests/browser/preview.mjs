// Run only against a disposable profile with an existing original and a missing
// preview for OMOIDE_PREVIEW_TEST_ID. Retry writes that profile's thumbnail.
import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { chromium } from "playwright";

const base = process.env.OMOIDE_WEB_TEST_URL;
const id = process.env.OMOIDE_PREVIEW_TEST_ID;
if (!base || !id) throw new Error("Set OMOIDE_WEB_TEST_URL and OMOIDE_PREVIEW_TEST_ID for a disposable profile.");
const output = process.env.OMOIDE_WEB_TEST_OUTPUT || "out/web-smoke/u2";
await mkdir(output, { recursive: true });
const browser = await chromium.launch({ channel: "chrome" });
const page = await browser.newPage({ viewport: { width: 1024, height: 700 } });
// A plain Cargo/wasm-bindgen build can supply its CSS when dx's asset binder
// is unavailable locally. Normal packaged builds use their generated assets.
if (process.env.OMOIDE_WEB_TEST_CSS) {
  const css = await readFile(process.env.OMOIDE_WEB_TEST_CSS, "utf8");
  await page.addInitScript(css => document.addEventListener("DOMContentLoaded", () => {
    const style = document.createElement("style"); style.textContent = css; document.head.append(style);
  }), css);
}
const errors = [];
page.on("pageerror", e => errors.push(e.message));
const endpoint = `**/api/media/${id}/preview`;
const card = page.locator(`[data-media-id="${id}"]`);
const results = [];
try {
  await page.goto(`${base}/images`);
  await card.getByText("Preview missing", { exact: true }).waitFor();
  const width = (await card.boundingBox()).width;
  let writes = 0;
  let release;
  await page.route(endpoint, async route => {
    if (route.request().method() !== "POST") return route.continue();
    writes++;
    await new Promise(resolve => { release = resolve; });
    await route.continue();
  });
  await card.getByRole("button", { name: "Retry", exact: true }).click();
  await card.getByRole("button", { name: "Generating preview…" }).waitFor();
  assert.equal(await card.getByRole("button", { name: "Generating preview…" }).isDisabled(), true);
  while (!release) await page.waitForTimeout(20);
  release();
  await card.locator(".media-image-error").waitFor({ state: "detached" });
  assert.equal(writes, 1);
  assert.equal(new URL(page.url()).pathname, "/images");
  assert.equal(await card.locator("img").evaluate(img => img.complete && img.naturalWidth > 0), true);
  assert.equal((await card.boundingBox()).width, width);
  results.push("Actual regeneration reloads the new thumbnail without navigating or resizing the card");
  await page.screenshot({ path: `${output}/preview-recovered.png` });

  await page.unroute(endpoint);
  await page.route("**/thumbnails/**", route => route.fulfill({ status: 404 }));
  await page.route(endpoint, route => route.fulfill({ json: {
    state: "preview_failed", original_exists: true, preview_exists: false,
    thumbnail_path: null, error: "Preview: Disk full",
  } }));
  await page.reload();
  await card.getByText("Preview generation failed", { exact: true }).waitFor();
  await card.getByRole("button", { name: "Retry", exact: true }).click();
  await card.getByRole("alert").filter({ hasText: "Disk full" }).waitFor();
  assert.equal(await card.getByRole("button", { name: "Retry", exact: true }).isEnabled(), true);
  results.push("Generation failures remain visible and retryable");

  await page.unroute(endpoint);
  await page.route(endpoint, route => route.fulfill({ json: {
    state: "original_missing", original_exists: false, preview_exists: false,
    thumbnail_path: null, error: null,
  } }));
  await page.reload();
  await card.getByText("Original file missing", { exact: true }).waitFor();
  assert.equal(await card.getByRole("button", { name: "Retry", exact: true }).count(), 0);
  results.push("Missing originals explain the failure and hide regeneration");
  assert.deepEqual(errors, []);
  await writeFile(`${output}/preview-report.json`, JSON.stringify({ results, errors }, null, 2));
  console.log(`${results.length} preview browser groups passed`);
} finally {
  await browser.close();
}
