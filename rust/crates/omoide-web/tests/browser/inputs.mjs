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
const errors = [], completed = [], appearanceQueries = [], searchQueries = [];
const matched = [91,92].map(id => ({id, media_id:1, person_id:2, thumbnail_path:id+'.jpg', bbox:[id===91 ? 320 : 800,240,160,240]}));
const orphans = [], detached = [];
let uploads = 0;
let matches = Array.from({length: 60}, (_, i) => ({id: i + 2, name: 'Match ' + (i + 2), similarity: 90})).reverse();
let personReads = 0, mediaReads = 0, rejectSave = true;
const browser = await chromium.launch({channel: 'chrome', headless: true});
try {
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const base = 'http://127.0.0.1:' + server.address().port;
  const page = await browser.newPage({locale: 'en-US'});
  page.setDefaultTimeout(8000);
  page.on('pageerror', e => errors.push(e.message));
  await page.route('**/originals/**', route => route.fulfill({
    contentType:'image/svg+xml',
    body:'<svg xmlns="http://www.w3.org/2000/svg" width="4000" height="3000"><rect width="100%" height="100%" fill="#abc"/></svg>'
  }));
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
    if (pathname === '/api/person/1/faces') return json({
      items: [{id: 10, media_id: 1, thumbnail_path: 'face.jpg'}], next_cursor: null});
    if (pathname === '/api/person/1/similarities') return json(matches);
    if (pathname === '/api/person/3') return json({...person, ...people[1]});
    if (pathname === '/api/person/2') return json({...person, ...people[0]});
    if (pathname === '/api/person/2/media-appearances') return json({items: [], next_cursor: null});
    if (pathname === '/api/person/') return json({items: people.filter(p =>
      p.name.includes(searchParams.get('name') || '')), next_cursor: null});
    if (pathname === '/api/media/1') {
      mediaReads++;
      return json({media, persons: people, faces: matched, orphans, tinge_available:true});
    }
    if (pathname === '/api/media/1/open-tinge') return json({});
    if (pathname === '/api/faces/detach') {
      detached.push(...request.postDataJSON().face_ids);
      for (const id of detached) {
        const [face] = matched.splice(matched.findIndex(f => f.id === id), 1);
        orphans.push({...face, person_id:null});
      }
      return json({});
    }
    if (pathname === '/api/search/by-image') {
      uploads++;
      return json([{...media,id:2}, {...media,id:3,duration:23}, media]);
    }
    if (pathname === '/api/media/' && searchParams.has('media_ids')) {
      // Return ID order to check that the UI restores similarity order.
      return json({items:[media, {...media,id:2}], next_cursor:null});
    }
    if (pathname === '/api/search/scenes') return json({items:[], next_cursor:null});
    if (pathname === '/api/search/combined') {
      searchQueries.push(searchParams);
      return json({media:[media], persons:[], next_cursor:null});
    }
    if (pathname === '/api/config/') return json({general: {}});
    if (pathname === '/api/person/1/media-appearances') {
      appearanceQueries.push(searchParams);
      if (searchParams.get('sort') === 'size_desc' && !searchParams.has('with_person_ids') && !searchParams.has('cursor')) {
        return json({items: Array.from({length: 30}, (_, i) => ({...media, id: i+2})), next_cursor: 'more'});
      }
      return json({items: [{...media, is_favorite: true}], next_cursor: null});
    }
    if (pathname === '/api/tags/') {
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

  await page.locator('#person-media-sort').selectOption('size_desc');
  await page.locator('#library-media-type').selectOption('image');
  assert.equal(await page.getByLabel('Minimum length (seconds)').count(),0);
  await page.locator('#library-format').fill('jpg, png');
  await page.getByLabel('Minimum file size (bytes)').fill('123');
  await page.getByLabel('Maximum resolution (MP)').fill('2.5');
  const applied = page.waitForResponse(r => r.url().includes('min_bytes=123'));
  await button('Apply filters').click();
  await applied;
  const query = appearanceQueries.at(-1);
  for (const [key,value] of Object.entries({sort:'size_desc', media_type:'image', min_bytes:'123',
    max_pixels:'2500000', format:'jpg, png', with_person_ids:'2'})) assert.equal(query.get(key),value);
  await page.locator('.media-favorite[aria-pressed="true"]').waitFor();
  const similar = page.getByRole('tab', {name:'Similar People',exact:true});
  await similar.click();
  const candidate = id => page.locator('.similar-card[data-person-id="'+id+'"]');
  await candidate(2).getByRole('checkbox').click();
  await candidate(3).getByRole('checkbox').click();
  await candidate(2).getByRole('link').evaluate(link => link.scrollIntoView({block: 'center'}));
  const matchScroll = await page.evaluate(() => scrollY);
  assert(matchScroll > 0);
  await candidate(2).getByRole('link').click();
  await page.getByRole('heading',{name:'Anna'}).waitFor();
  assert.equal(await page.locator('#person-media-sort').inputValue(),'newest');
  await page.goBack();
  await candidate(2).getByRole('checkbox',{checked:true}).waitFor();
  await candidate(3).getByRole('checkbox',{checked:true}).waitFor();
  await page.getByRole('button',{name:/^Merge 2 people/}).waitFor();
  await page.waitForFunction(y => Math.abs(scrollY - Math.min(y,document.documentElement.scrollHeight-innerHeight)) < 30, matchScroll);
  await page.goForward();
  await page.getByRole('heading',{name:'Anna'}).waitFor();
  matches = matches.filter(m => m.id !== 3);
  await page.goBack();
  await candidate(2).getByRole('checkbox',{checked:true}).waitFor();
  await page.getByRole('button',{name:/^Merge 1 person/}).waitFor();
  await page.getByRole('tab',{name:/Media Appearances/}).click();
  await button('Remove Anna').waitFor();
  assert.equal(await page.locator('#person-media-sort').inputValue(),'size_desc');
  assert.equal(await page.locator('#library-format').inputValue(),'jpg, png');
  await page.setViewportSize({width:390, height:844});
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.setViewportSize({width:1280, height:720});
  await button('Clear filters').click();
  await page.getByRole('button',{name:'Filters (0)'}).waitFor();
  assert.equal(await page.locator('#library-format').inputValue(),'');
  assert.equal(await page.locator('#person-media-sort').inputValue(),'size_desc');
  await button('Load more').scrollIntoViewIfNeeded();
  const last = page.locator('[data-media-id="1"] .media-card-link');
  await last.scrollIntoViewIfNeeded();
  const mediaScroll = await page.evaluate(() => scrollY);
  assert(mediaScroll > 0);
  await last.click();
  await page.locator('.viewer-title').waitFor();
  await button('Back to results').click();
  await page.waitForURL(base + '/person/1');
  await last.waitFor();
  await page.waitForFunction(y => Math.abs(scrollY - y) < 30, mediaScroll);
  assert.equal(await page.locator('.media-card-link').count(), 31);
  assert.equal(await page.locator('#person-media-sort').inputValue(),'size_desc');
  await page.goForward();
  await page.waitForURL(url => url.pathname === '/medium/1');
  await page.locator('.viewer-title').waitFor();
  await page.goBack();
  await page.waitForURL(base + '/person/1');
  await page.getByRole('tab',{name:'Faces',exact:true}).click();
  const face = page.getByRole('checkbox',{name:'Select face 10'});
  await face.click();
  await search.fill('Ann');
  await page.getByRole('option',{name:'Anna'}).click();
  await page.getByRole('link',{name:'Open Anna'}).click();
  await page.getByRole('heading',{name:'Anna'}).waitFor();
  await page.goBack();
  await page.getByRole('button',{name:'Assign to Anna'}).waitFor();
  assert.equal(await face.getAttribute('aria-checked'),'true');
  assert.equal(await search.inputValue(),'Ann');
  await page.goto(base + '/people');
  await page.locator('#people-name').fill('Ann');
  await page.waitForFunction(() => document.querySelectorAll('.search-person').length === 1);
  await page.locator('.search-person-link').click();
  await page.getByRole('heading',{name:'Anna'}).waitFor();
  await page.goBack();
  await page.locator('#people-name').waitFor();
  assert.equal(await page.locator('#people-name').inputValue(),'Ann');
  mediaReads = 0;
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
  await button('Cancel').click();
  await page.locator('.person-matches [data-face-id="91"] img[src*="91.jpg"]').waitFor();
  await page.getByText('Manually linked without a face', {exact:true}).waitFor();
  assert.equal(await page.locator('.cleanup-face').count(), 0);
  await button('Open image lightbox').waitFor();
  await button('Start face cleanup').click();
  const overlay = button('Face 91 · Anna');
  await overlay.waitFor();
  for (const viewport of [{width:390,height:844}, {width:1280,height:720}]) {
    await page.setViewportSize(viewport);
    const photo = await page.locator('#cleanup-image').boundingBox();
    const box = await overlay.boundingBox();
    assert(photo.width > 200 && photo.width <= viewport.width);
    assert(Math.abs(box.x - photo.x - photo.width/4) < 1);
    assert(Math.abs(box.y - photo.y - photo.height/4) < 1);
    assert(Math.abs(box.width - photo.width/8) < 1);
    assert(Math.abs(box.height - photo.height/4) < 1);
  }
  const legacyScale = page.getByLabel('Use original photo coordinates for older scans');
  await legacyScale.check();
  const photoWidth = (await page.locator('#cleanup-image').boundingBox()).width;
  assert(Math.abs((await overlay.boundingBox()).width - photoWidth * 160 / 4000) < 1);
  await legacyScale.uncheck();
  await overlay.click();
  assert(await page.getByLabel('Select face 91 matched to Anna').isChecked());
  await page.getByLabel('Select face 91 matched to Anna').uncheck();
  assert.equal(await overlay.getAttribute('aria-pressed'),'false');
  await overlay.click();
  await button('Detach Faces').click();
  await button('Confirm').click();
  await page.getByRole('checkbox', {name:'Select face 91', exact:true}).waitFor();
  assert.deepEqual(detached, [91]);
  await page.getByLabel('Select face 92 matched to Anna').waitFor();
  await button('Face 91 · Unassigned').waitFor();
  await button('Finish face cleanup').click();
  await button('Open image lightbox').waitFor();
  assert.equal(await page.locator('.cleanup-face').count(),0);
  await button('Start face cleanup').click();
  await button('Face 92 · Anna').click();
  await page.getByRole('tab', {name:'Similar',exact:true}).click();
  await button('Open image lightbox').waitFor();
  await page.getByRole('tab', {name:/^People/}).click();
  await button('Start face cleanup').waitFor();
  assert(!await page.getByLabel('Select face 92 matched to Anna').isChecked());
  await button('Start face cleanup').click();
  await button('Hide details').click();
  await button('Open image lightbox').waitFor();
  await button('Show details').click();
  await button('Start face cleanup').waitFor();
  assert.equal(await page.locator('.cleanup-face').count(),0);
  await button('More').click();
  await page.getByRole('menuitem', {name:'Open in Tinge'}).click();
  const opened = page.locator('.viewer-notices .ui-snackbar').filter({hasText:'Opened.'});
  await opened.waitFor();
  assert.equal(await page.locator('.ui-toast-viewport').getByText('Opened.').count(),0);
  await opened.hover();
  await page.waitForTimeout(4200);
  assert(await opened.isVisible());
  await page.mouse.move(1,1);
  await opened.waitFor({state:'hidden'});

  await page.goto(base + '/searchresults?category=media&query=Anna+train');
  await button('Filters (0)').click();
  await page.locator('#camera-model').fill('iPhone');
  await page.getByLabel('Include all of these people').fill('Ann');
  await page.getByRole('option',{name:'Anna',exact:true}).click();
  await page.getByLabel('Exclude any of these people').fill('Be');
  await page.getByRole('option',{name:'Beth',exact:true}).click();
  await page.getByLabel('Minimum resolution (MP)').fill('3');
  await page.getByLabel('Maximum file size (bytes)').fill('5000000');
  const filtered = page.waitForResponse(r => r.url().includes('camera_model=iPhone'));
  await button('Apply filters').click();
  await filtered;
  for (const [key,value] of Object.entries({query:'Anna train', camera_model:'iPhone',
    include_person_ids:'2',exclude_person_ids:'3',min_pixels:'3000000', max_bytes:'5000000'})) assert.equal(searchQueries.at(-1).get(key),value);
  await page.locator('.media-card-link').click();
  await button('Back to results').click();
  await page.locator('#camera-model').waitFor();
  assert.equal(await page.locator('#camera-model').inputValue(),'iPhone');
  await button('Remove Anna').waitFor();
  await button('Remove Beth').waitFor();
  await button('Clear filters').click();
  await button('Filters (0)').waitFor();
  assert(!new URL(page.url()).searchParams.has('include_person_ids'));
  assert(!new URL(page.url()).searchParams.has('exclude_person_ids'));
  assert.equal(new URL(page.url()).searchParams.get('query'), 'Anna train');
  await page.goto(base + '/searchresults?category=scene&query=train');
  await button('Filters (0)').click();
  await page.locator('#camera-make').fill('Apple');
  const scenes = page.waitForRequest(r => r.url().includes('/api/search/scenes?') && r.url().includes('camera_make=Apple'));
  await button('Apply filters').click();
  assert.equal(new URL((await scenes).url()).searchParams.get('query'), 'train');

  await page.locator('#search-image-file').setInputFiles({
    name:'example.png', mimeType:'image/png', buffer:Buffer.from('fixture')
  });
  await page.getByRole('heading',{name:'Similar Image Results'}).waitFor();
  if (!await page.locator('#camera-model').isVisible()) await button('Filters (0)').click();
  assert.equal(await page.locator('#camera-make').inputValue(), '');
  await page.locator('#camera-model').fill('iPhone');
  await page.locator('#search-media-filter').selectOption('image');
  await button('Filters (1)').waitFor();
  assert.equal(await page.locator('#camera-model').inputValue(), 'iPhone');
  assert.equal(await page.getByLabel('Minimum length (seconds)').count(),0);
  const subset = page.waitForRequest(r => r.url().includes('/api/media/?') && r.url().includes('camera_model=iPhone'));
  await button('Apply filters').click();
  const matchParams = new URL((await subset).url()).searchParams;
  assert.equal(matchParams.get('media_type'), 'image');
  assert.deepEqual(matchParams.getAll('media_ids'), ['2','3','1']);
  await page.locator('.search-results [data-media-id="2"]').waitFor();
  assert.deepEqual(await page.locator('.search-results [data-media-id]').evaluateAll(
    cards => cards.map(c => c.dataset.mediaId)), ['2','1']);
  assert.equal(uploads, 1);
  assert.deepEqual(errors, []);
  console.log('PASS drafts, pickers, filters, matching, viewer navigation, People search, face cleanup, notifications and people filters');
} finally {
  server.close();
  await browser.close();
}
