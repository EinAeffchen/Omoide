// Run against the built WASM bundle. All requests stay in the browser fixture.
import assert from 'node:assert/strict';
import {createReadStream} from 'node:fs';
import {readFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
const {chromium} = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const publicDir = path.resolve(process.env.OMOIDE_WEB_PUBLIC ||
  fileURLToPath(new URL('../../../../target/dx/omoide-web/debug/web/public/', import.meta.url)));
const index = await readFile(path.join(publicDir, 'index.html'), 'utf8');
const mime = {'.wasm': 'application/wasm', '.js': 'text/javascript', '.css': 'text/css'};
const server = createServer((request, response) => {
  const {pathname} = new URL(request.url, 'http://localhost');
  if (pathname.startsWith('/static/')) {
    const file = path.resolve(publicDir, '.' + decodeURIComponent(pathname.slice(7)));
    assert(file.startsWith(publicDir + path.sep));
    response.setHeader('Content-Type', mime[path.extname(file)] || 'application/octet-stream');
    return createReadStream(file).on('error', () => response.writeHead(404).end()).pipe(response);
  }
  response.setHeader('Content-Type', 'text/html; charset=utf-8');
  response.end(index.replace('<head>', '<head><script>window.runtimeConfig = {"VITE_API_ENABLE_PEOPLE":"true"};</script>'));
});
const person = {id: 1, name: null, tags: [], appearance_count: 0};
const people = [{id: 2, name: 'Anna'}, {id: 3, name: 'Beth'}];
const date = '2026-01-01T00:00:00';
const media = {id: 1, path: '/photo.jpg', filename: 'photo.jpg', size: 1, views: 0,
  inserted_at: date, created_at: date, faces: [], scenes: [], tags: [], extracted_scenes: false};
const errors = [], completed = [];
let personReads = 0, mediaReads = 0, rejectSave = true;
const browser = await chromium.launch({channel: 'chrome', headless: true});
try {
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const base = 'http://127.0.0.1:' + server.address().port;
  const page = await browser.newPage({locale: 'en-US'});
  page.setDefaultTimeout(8000);
  page.on('pageerror', e => errors.push(e.message));
  await page.route('**/api/**', route => {
    const request = route.request();
    const {pathname, searchParams} = new URL(request.url());
    const json = value => route.fulfill({json: value});
    if (pathname === '/api/tasks/completed') return json(completed);
    if (pathname === '/api/person/1') {
      if (request.method() === 'PATCH') {
        if (rejectSave) return route.fulfill({status: 503, json: {detail: 'Rename unavailable'}});
        person.name = request.postDataJSON().name;
      } else personReads++;
      return json(person);
    }
    if (pathname === '/api/person/') return json({items: people.filter(p =>
      p.name.includes(searchParams.get('name') || '')), next_cursor: null});
    if (pathname === '/api/media/1') {
      mediaReads++;
      return json({media, persons: [], faces: [], orphans: []});
    }
    if (pathname === '/api/config/') return json({general: {}});
    if (pathname === '/api/person/1/media-appearances' || pathname === '/api/tags/') {
      return json({items: [], next_cursor: null});
    }
    return json([]);
  });
  const poll = () => page.waitForResponse(base + '/api/tasks/completed');
  const button = name => page.getByRole('button', {name, exact: true});
  const name = page.locator('#person-name');
  await page.goto(base + '/person/1');
  await name.pressSequentially('Ak');
  await poll();
  // Let an ordinary poll finish before publishing a real completion.
  await poll();
  assert.equal(await name.inputValue(), 'Ak');
  assert.equal(personReads, 1);
  person.appearance_count = 3;
  completed.push({id: 'one', task_type: 'cluster_persons', status: 'completed',
    processed: 1, total: 1, created_at: date});
  await page.getByText('3 appearances found', {exact: true}).waitFor();
  await page.keyboard.type('i');
  assert.equal(await name.inputValue(), 'Aki');
  await name.press('Enter');
  await page.getByText('Rename unavailable', {exact: true}).waitFor();
  assert.equal(await name.inputValue(), 'Aki');
  rejectSave = false;
  await name.fill('  Aki  ');
  await button('Save person').click();
  await page.getByRole('heading', {name: 'Aki', exact: true}).waitFor();
  assert.equal(person.name, 'Aki');
  await page.waitForFunction(() => document.querySelector('#person-name')?.value === 'Aki');
  await name.fill('');
  completed[0].id = 'two';
  person.appearance_count = 4;
  await page.getByText('4 appearances found', {exact: true}).waitFor();
  assert.equal(await name.inputValue(), '');

  await button('Merge into…').click();
  const search = page.locator('#assign-person-search');
  await search.fill('An');
  await page.getByRole('option', {name: 'Anna'}).click();
  assert(await button('Confirm').isEnabled());
  // Hold the next response to check that the previous result is no longer actionable.
  const nextSearch = Promise.withResolvers();
  await page.route('**/api/person/?name=Be', async route => {
    await nextSearch.promise;
    await route.fallback();
  }, {times: 1});
  await search.fill('Be');
  await page.getByText('Searching people…', {exact: true}).waitFor();
  assert.equal(await page.getByRole('option', {name: 'Anna'}).count(), 0);
  assert(await button('Confirm').isDisabled());
  nextSearch.resolve();
  await page.getByRole('option', {name: 'Beth'}).waitFor();
  assert(await button('Confirm').isDisabled());
  await button('Cancel').click();

  await page.getByRole('button', {name: /^Filters/}).click();
  const filter = page.getByRole('combobox', {name: 'Also including', exact: true});
  await filter.fill('An');
  await page.getByRole('option', {name: 'Anna'}).waitFor();
  await filter.dispatchEvent('keydown', {key: 'Enter', isComposing: true, bubbles: true});
  assert.equal(await filter.getAttribute('aria-expanded'), 'true');
  assert.equal(await filter.inputValue(), 'An');
  await filter.press('Enter');
  await button('Remove Anna').waitFor();

  await page.goto(base + '/medium/1');
  await page.getByRole('tab', {name: /^People/}).click();
  await button('Attach Media to Person').click();
  const attach = page.locator('#face-person-search');
  await attach.fill('An');
  await page.getByRole('radio', {name: 'Anna'}).check();
  await attach.fill('Be');
  await page.getByRole('radio', {name: 'Beth'}).waitFor();
  assert(await button('Confirm').isDisabled());
  await poll();
  await poll();
  assert.equal(mediaReads, 1);
  assert.equal(await attach.inputValue(), 'Be');
  assert.deepEqual(errors, []);
  console.log('PASS person drafts, task refresh, person pickers and IME input');
} finally {
  server.close();
  await browser.close();
}
