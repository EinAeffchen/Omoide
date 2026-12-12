// Branding integration check against an isolated server with the built frontend.
import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE || "playwright");
const base = process.env.OMOIDE_WEB_TEST_URL || "http://127.0.0.1:8148";
const output = path.resolve(process.env.OMOIDE_WEB_TEST_OUTPUT || fileURLToPath(new URL("../../../../../out/brand-smoke/browser", import.meta.url)));
await mkdir(output, { recursive: true });
const browser = await chromium.launch({ channel: "chrome", headless: true });
const results = [];
const errors = [];
function contrast(a, b) {
  const luma = value => {
    const rgb = value.match(/[\d.]+/g).slice(0, 3).map(Number).map(v => {
      v /= 255; return v <= .04045 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4;
    });
    return rgb[0] * .2126 + rgb[1] * .7152 + rgb[2] * .0722;
  };
  const x = luma(a), y = luma(b);
  return (Math.max(x, y) + .05) / (Math.min(x, y) + .05);
}
try {
  for (const theme of ["dark", "light"]) {
    const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
    await context.addInitScript(mode => {
      if (localStorage.getItem("themeMode") === null) localStorage.setItem("themeMode", mode);
    }, theme);
    const page = await context.newPage();
    page.on("pageerror", e => errors.push(e.message));
    page.on("response", r => { if (r.status() >= 400) errors.push(`${r.status()} ${r.url()}`); });
    await page.goto(`${base}/_ui`);
    await page.getByRole("heading", { name: "UI components", exact: true }).waitFor();
    await page.waitForFunction(() => [...document.querySelectorAll(".brand img")].every(i => i.complete && i.naturalWidth));
    const logo = await page.locator(".sidebar .brand img").getAttribute("src");
    assert.match(logo, new RegExp(`logo-${theme}`));
    assert.equal(await page.locator('meta[name="theme-color"]').getAttribute("content"), theme === "dark" ? "#211e1b" : "#f5f0e7");
    for (const rel of ["icon", "apple-touch-icon", "manifest"]) {
      for (const href of await page.locator(`link[rel="${rel}"]`).evaluateAll(links => links.map(l => l.href))) {
        const response = await context.request.get(href);
        assert.equal(response.status(), 200, href);
        if (rel !== "manifest") assert.match(response.headers()["content-type"], /image\//, href);
      }
    }
    const manifest = await (await context.request.get(`${base}/static/brand/site.webmanifest`)).json();
    for (const icon of manifest.icons) {
      assert.equal((await context.request.get(`${base}/static/brand/${icon.src}`)).status(), 200);
    }
    const colors = await page.evaluate(() => {
      const style = el => { const s = getComputedStyle(el); return [s.color, s.backgroundColor]; };
      return { body: style(document.body), button: style(document.querySelector(".ui-button.primary")) };
    });
    assert.ok(contrast(...colors.body) >= 7, `${theme} body contrast`);
    assert.ok(contrast(...colors.button) >= 4.5, `${theme} primary button contrast`);
    await page.screenshot({ path: path.join(output, `${theme}-desktop.png`), fullPage: true });
    const other = theme === "dark" ? "light" : "dark";
    await page.getByRole("button", { name: `Switch to ${other} theme`, exact: true }).click();
    await page.waitForFunction(mode => document.documentElement.dataset.theme === mode, other);
    await page.waitForFunction(mode => document.querySelector(".sidebar .brand img").src.includes(`logo-${mode}`), other);
    assert.equal(await page.locator('meta[name="theme-color"]').getAttribute("content"), other === "dark" ? "#211e1b" : "#f5f0e7");
    // Prove the user's toggle survives reload before returning to this theme.
    await page.reload();
    await page.getByRole("heading", { name: "UI components", exact: true }).waitFor();
    assert.equal(await page.locator("html").getAttribute("data-theme"), other);
    await page.getByRole("button", { name: `Switch to ${theme} theme`, exact: true }).click();
    await page.reload();
    await page.getByRole("heading", { name: "UI components", exact: true }).waitFor();
    assert.equal(await page.locator("html").getAttribute("data-theme"), theme);
    for (const width of [1024, 390]) {
      await page.setViewportSize({ width, height: 844 });
      await page.getByRole("button", { name: "Open navigation", exact: true }).click();
      const drawer = page.getByRole("dialog", { name: "Navigation", exact: true });
      await drawer.waitFor();
      const image = drawer.locator(".brand img");
      await image.waitFor();
      const bounds = await image.boundingBox();
      assert.ok(bounds.width > 100 && bounds.width <= width, `${width}px logo size`);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      await page.screenshot({ path: path.join(output, `${theme}-${width}-navigation.png`) });
      await page.keyboard.press("Escape");
      await drawer.waitFor({ state: "hidden" });
    }
    results.push({ theme, bodyContrast: contrast(...colors.body), buttonContrast: contrast(...colors.button), status: "passed" });
    await context.close();
  }
  assert.deepEqual(errors, []);
  console.log(JSON.stringify(results));
} finally {
  await browser.close();
  await writeFile(path.join(output, "report.json"), JSON.stringify({ results, errors }, null, 2));
}
