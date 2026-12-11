// UI screenshot matrix for the Dioxus frontend (PLAN.md Phase 8, U8).
//
// Visits a fixed set of routes at several widths and both themes against a
// running Omoide server, saves full-viewport PNGs and writes report.json with
// the issues a screenshot alone hides: horizontal overflow, broken images,
// unlabeled buttons, touch targets under 24px, console errors and HTTP errors.
//
// Navigation only: the script never clicks actions or sends writes, so it is
// safe against the default (dev) profile. Never point it at the M: profile.
//
//   cd rust/crates/omoide-web/tests/browser && npm ci   (once, installs Playwright)
//   node scripts/rust_port/ui_screens.mjs --base http://127.0.0.1:49695 \
//        [--out out/ui-screens] [--sizes 1024x700,1440x900,1920x1080] \
//        [--themes dark,light] [--routes /,/people,/medium/1]
//
// Exit code 1 when any page overflows horizontally or throws an uncaught
// exception; the rest of the report is informational.
import { mkdir, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = path.resolve(fileURLToPath(new URL("../../", import.meta.url)));
const args = Object.fromEntries(
  process.argv.slice(2).reduce((pairs, value, i, all) => (value.startsWith("--") ? [...pairs, [value.slice(2), all[i + 1]]] : pairs), []),
);
if (!args.base) {
  console.error("usage: node scripts/rust_port/ui_screens.mjs --base <server url> [--out dir] [--sizes WxH,...] [--themes dark,light] [--routes /a,/b]");
  process.exit(2);
}
const base = args.base.replace(/\/$/, "");
const out = path.resolve(root, args.out || "out/ui-screens");
const sizes = (args.sizes || "1024x700,1440x900,1920x1080").split(",").map((s) => s.split("x").map(Number));
const themes = (args.themes || "dark,light").split(",");
const defaultRoutes = [
  "/", "/images", "/videos", "/favorites", "/albums", "/events", "/highlights",
  "/people", "/places", "/map", "/tags", "/orphanfaces", "/nopersons", "/geotagger",
  "/duplicates", "/missingfiles", "/statistics", "/configuration",
];
const routes = args.routes ? args.routes.split(",") : defaultRoutes;

const require = createRequire(path.join(root, "rust/crates/omoide-web/tests/browser/package.json"));
const playwright = await import(process.env.PLAYWRIGHT_MODULE || pathToFileURL(require.resolve("playwright")).href);
const chromium = playwright.chromium || playwright.default.chromium;

// Add one media and one person page from the library itself, so the viewer
// and person layouts are always covered.
async function firstId(url, pick) {
  try { return pick(await fetch(base + url).then((r) => r.json())); } catch { return undefined; }
}
if (!args.routes) {
  const media = await firstId("/api/media/?limit=1", (d) => (d.items || d)[0]?.id);
  const person = await firstId("/api/person/?limit=1&sort=appearances_desc", (d) => (d.items || d)[0]?.id);
  if (media) routes.push(`/medium/${media}`);
  if (person) routes.push(`/person/${person}`);
}

const PROBE = () => {
  const visible = (e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0; };
  const label = (e) => (e.getAttribute("aria-label") || e.title || e.textContent || "").trim().slice(0, 40);
  return {
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth,
    images: document.images.length,
    broken: [...document.images].filter((i) => i.complete && i.naturalWidth === 0).map((i) => i.src).slice(0, 20),
    unlabeledButtons: [...document.querySelectorAll("button")].filter((b) => visible(b) && !label(b)).length,
    smallTargets: [...new Set([...document.querySelectorAll("button,a[href],[role=button],[role=checkbox]")]
      .filter((e) => { const r = e.getBoundingClientRect(); return r.width > 0 && (r.width < 24 || r.height < 24); })
      .map((e) => `${label(e)} ${Math.round(e.getBoundingClientRect().width)}x${Math.round(e.getBoundingClientRect().height)}`))].slice(0, 30),
  };
};

await mkdir(out, { recursive: true });
const browser = await chromium.launch({ channel: "chrome", headless: process.env.HEADED !== "1" });
const report = [];
let failed = false;
try {
  for (const theme of themes) {
    for (const [width, height] of sizes) {
      const context = await browser.newContext({ viewport: { width, height } });
      await context.addInitScript((mode) => { try { localStorage.setItem("themeMode", mode); } catch {} }, theme);
      const page = await context.newPage();
      for (const route of routes) {
        const log = [];
        const onConsole = (m) => { if (m.type() === "error") log.push(`console: ${m.text()}`); };
        const onError = (e) => log.push(`exception: ${e.message}`);
        const onResponse = (r) => { if (r.status() >= 400) log.push(`http ${r.status()}: ${r.url()}`); };
        page.on("console", onConsole); page.on("pageerror", onError); page.on("response", onResponse);
        await page.goto(base + route, { waitUntil: "networkidle", timeout: 30000 }).catch((e) => log.push(`navigation: ${e.message}`));
        await page.waitForTimeout(800);
        const probe = await page.evaluate(PROBE);
        const name = `${theme}-${width}-${route.replace(/[^a-z0-9]+/gi, "_").replace(/^_|_$/g, "") || "home"}.png`;
        await page.screenshot({ path: path.join(out, name) });
        page.off("console", onConsole); page.off("pageerror", onError); page.off("response", onResponse);
        const overflow = probe.scrollWidth > probe.innerWidth;
        const exception = log.some((l) => l.startsWith("exception"));
        if (overflow || exception) failed = true;
        report.push({ route, theme, width, height, screenshot: name, overflow, ...probe, log });
        console.log(`${overflow || exception ? "FAIL" : "ok  "} ${theme} ${width} ${route}${overflow ? " (horizontal overflow)" : ""}${probe.broken.length ? ` (${probe.broken.length} broken images)` : ""}`);
      }
      await context.close();
    }
  }
} finally {
  await browser.close();
  await writeFile(path.join(out, "report.json"), JSON.stringify({ base, generated: new Date().toISOString(), pages: report }, null, 1));
}
console.log(`${report.length} screenshots and report.json in ${out}`);
process.exit(failed ? 1 : 0);
