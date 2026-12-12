// Real WASM UI with a disposable HTTP server and read-only API fixtures.
// Run after `dx build --package omoide-web --platform web --locked --offline`.
import assert from 'node:assert/strict';
import {createServer} from 'node:http';
import {readFile} from 'node:fs/promises';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const {chromium} = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const root = fileURLToPath(new URL('../../../../../', import.meta.url));
const publicDir = path.resolve(process.env.OMOIDE_WEB_PUBLIC || path.join(root, 'rust/target/dx/omoide-web/debug/web/public'));
const index = await readFile(path.join(publicDir, 'index.html'), 'utf8');
const runtime = {VITE_API_ENABLE_PEOPLE: 'true', APP_VERSION: 'i18n-test'};
const writes = [];
const fixture = {
  id: 1, filename: 'Favorites', path: '/fixture/Favorites', width: 1, height: 1,
  views: 0, inserted_at: '2026-12-12T00:00:00', created_at: '2026-12-12T00:00:00',
  thumbnail_path: 'fixture.png', size: 1, is_favorite: false,
};
const mime = {'.wasm': 'application/wasm', '.js': 'text/javascript', '.css': 'text/css', '.png': 'image/png', '.svg': 'image/svg+xml', '.woff2': 'font/woff2'};
const server = createServer(async (request, response) => {
  const url = new URL(request.url, 'http://localhost');
  const json = value => {response.setHeader('Content-Type', 'application/json'); response.end(JSON.stringify(value));};
  try {
    if (request.method !== 'GET') {
      writes.push(request.url); response.statusCode = 405; return json({detail: 'Read-only test fixture'});
    }
    if (url.pathname.startsWith('/api/')) {
      if (url.pathname === '/api/config/') return json({general: {home_widgets: [{id: 'recent_media', enabled: true}]}});
      if (url.pathname === '/api/version/update') return json({enabled: false, current_version: 'test'});
      if (url.pathname.startsWith('/api/media/')) return json({items: [fixture], next_cursor: null});
      return json([]);
    }
    if (url.pathname.startsWith('/thumbnails/')) {
      response.setHeader('Content-Type', 'image/png');
      return response.end(Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aD1sAAAAASUVORK5CYII=', 'base64'));
    }
    if (url.pathname.startsWith('/static/')) {
      const file = path.resolve(publicDir, '.' + decodeURIComponent(url.pathname.slice('/static'.length)));
      assert.ok(file.startsWith(publicDir + path.sep));
      response.setHeader('Content-Type', mime[path.extname(file)] || 'application/octet-stream');
      return response.end(await readFile(file));
    }
    response.setHeader('Content-Type', 'text/html; charset=utf-8');
    response.end(index.replace('<head>', `<head><script>window.runtimeConfig = ${JSON.stringify(runtime)};</script>`));
  } catch (error) {
    response.statusCode = 404; response.end(String(error));
  }
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const base = `http://127.0.0.1:${server.address().port}`;
const browser = await chromium.launch({channel: 'chrome', headless: true});
const errors = [];
const attachErrors = page => page.on('pageerror', error => errors.push(error.message));
const selector = page => page.locator('.language-selector select');
try {
  const context = await browser.newContext({locale: 'de-DE', viewport: {width: 1440, height: 1000}});
  const page = await context.newPage(); attachErrors(page);
  await page.goto(base + '/images');
  await page.getByRole('heading', {name: 'Bilder', exact: true}).waitFor();
  assert.equal(await selector(page).inputValue(), 'de');
  assert.equal(await page.locator('html').getAttribute('lang'), 'de');
  await page.getByRole('img', {name: 'Favorites', exact: true}).waitFor();
  await page.locator('#library-search').fill('Images & 日本語');
  for (const [language, heading, sort] of [['ja', '画像', '並べ替え'], ['es', 'Imágenes', 'Ordenar por'], ['en', 'Images', 'Sort by']]) {
    await selector(page).selectOption(language);
    await page.getByRole('heading', {name: heading, exact: true}).waitFor();
    assert.equal(await page.locator('html').getAttribute('lang'), language);
    await page.getByLabel(sort, {exact: true}).waitFor();
    assert.equal(await page.locator('#library-search').inputValue(), 'Images & 日本語');
    assert.equal(await page.getByRole('img', {name: 'Favorites', exact: true}).count(), 1);
  }
  await selector(page).selectOption('es');
  await page.reload();
  await page.getByRole('heading', {name: 'Imágenes', exact: true}).waitFor();
  assert.equal(await page.evaluate(() => localStorage.getItem('language')), 'es');
  await page.goto(base + '/configuration');
  await page.getByRole('heading', {name: 'Configuración', exact: true}).waitFor();
  await page.getByLabel('Puerto', {exact: true}).waitFor();
  await page.getByLabel('Puerto', {exact: true}).fill('9000');
  await selector(page).selectOption('ja');
  await page.getByRole('heading', {name: '設定', exact: true}).waitFor();
  assert.equal(await page.getByLabel('ポート', {exact: true}).inputValue(), '9000');
  await page.setViewportSize({width: 390, height: 844});
  assert.ok(await selector(page).isVisible());
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  await page.getByRole('button', {name: 'ナビゲーションを開く', exact: true}).click();
  await page.getByRole('dialog', {name: 'ナビゲーション', exact: true}).waitFor();
  await context.close();

  for (const [locale, expected] of [['ja-JP', 'ja'], ['es-MX', 'es'], ['fr-FR', 'en']]) {
    const fresh = await browser.newContext({locale});
    const page = await fresh.newPage(); attachErrors(page);
    await page.goto(base + '/images');
    await selector(page).waitFor();
    assert.equal(await selector(page).inputValue(), expected);
    await fresh.close();
  }
  runtime.VITE_API_PRESENTATION_MODE = 'true';
  const restricted = await browser.newContext({locale: 'es-ES'});
  await restricted.addInitScript(() => {
    Object.defineProperty(window, 'localStorage', {get() {throw new DOMException('Unavailable', 'SecurityError');}});
  });
  const restrictedPage = await restricted.newPage(); attachErrors(restrictedPage);
  await restrictedPage.goto(base + '/images');
  await restrictedPage.getByRole('heading', {name: 'Imágenes', exact: true}).waitFor();
  await restrictedPage.getByText('Solo lectura', {exact: true}).waitFor();
  assert.equal(await restrictedPage.getByRole('link', {name: 'Configuración', exact: true}).count(), 0);
  await selector(restrictedPage).selectOption('ja');
  await restrictedPage.getByRole('heading', {name: '画像', exact: true}).waitFor();
  await restricted.close();
  assert.deepEqual(writes, [], 'Language changes must not write server settings');
  assert.deepEqual(errors, []);
  console.log('PASS language detection, live switching, persistence, metadata, draft preservation, mobile navigation, read-only mode, and unavailable storage');
} finally {
  await browser.close();
  await new Promise(resolve => server.close(resolve));
}
