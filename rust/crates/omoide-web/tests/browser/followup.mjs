// Regression checks for the frontend follow-up on the disposable people profile.
import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {execFileSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
const {chromium} = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const root = fileURLToPath(new URL('../../../../../', import.meta.url));
const base = process.env.OMOIDE_WEB_TEST_URL || 'http://127.0.0.1:8136';
const output = path.join(root, 'out/web-smoke/frontend-followup');
await mkdir(output, {recursive:true});
const api = p => fetch(base+p).then(r=>r.json());
const settings = await api('/api/config/');
assert.equal(path.resolve(settings.general.data_dir).toLowerCase(), path.resolve(root,'out/web-smoke/p5-8/appdata/omoide').toLowerCase());
assert.deepEqual(settings.general.media_dirs, []);
execFileSync(path.join(root,'.venv',process.platform==='win32'?'Scripts/python.exe':'bin/python'), [fileURLToPath(new URL('./people-fixture.py',import.meta.url)), 'reset']);
const browser = await chromium.launch({channel:'chrome',headless:true});
const context = await browser.newContext({viewport:{width:1440,height:900}});
await context.route('**/api/config/', async route => {
  const response = await route.fetch(); const json = await response.json();
  json.general.is_binary = true; json.general.is_docker = false;
  await route.fulfill({response,json});
});
const page = await context.newPage(); page.setDefaultTimeout(12000);
const errors = [], results = [];
page.on('pageerror', e=>errors.push(e.message));
async function check(name, fn) {
  try { await fn(); results.push({name,status:'passed'}); console.log('PASS '+name); }
  catch(e) { results.push({name,status:'failed',error:e.stack}); console.error('FAIL '+name+': '+e.message); await page.screenshot({path:path.join(output,'failure-'+results.length+'.png')}); }
}
const filters = () => page.getByRole('button',{name:/^Filters/});
try {
  await check('initial desktop history boundary, back/forward and branch', async()=>{
    await page.goto(base+'/images'); await page.locator('[data-media-id]').first().waitFor();
    const back = page.getByRole('button',{name:'Go back',exact:true});
    const forward = page.getByRole('button',{name:'Go forward',exact:true});
    await back.waitFor(); assert(await back.isDisabled()); assert(await forward.isDisabled());
    await page.locator('#sidebar').getByRole('link',{name:'Videos',exact:true}).click();
    await page.waitForURL(url=>url.pathname==='/videos'); assert(await back.isEnabled());
    await back.click(); await page.waitForURL(url=>url.pathname==='/images'); assert(await back.isDisabled()); assert(await forward.isEnabled());
    await forward.click(); await page.waitForURL(url=>url.pathname==='/videos'); assert(await forward.isDisabled());
    await back.click(); await page.waitForURL(url=>url.pathname==='/images');
    await page.locator('#sidebar').getByRole('link',{name:'People',exact:true}).click();
    await page.waitForURL(url=>url.pathname==='/people'); assert(await forward.isDisabled());
  });
  await check('face selection and loaded pages survive viewer close and browser back',async()=>{
    await page.goto(base+'/orphanfaces'); await page.locator('[data-face-id]').first().waitFor();
    await page.getByRole('button',{name:'Load more',exact:true}).scrollIntoViewIfNeeded().catch(()=>{});
    await page.waitForFunction(()=>document.querySelectorAll('[data-face-id]').length>=21);
    const ids = await page.locator('[data-face-id]').evaluateAll(nodes=>nodes.map(n=>n.dataset.faceId));
    const chosen = [ids[0],ids.at(-1)];
    for(const id of chosen) await page.getByRole('checkbox',{name:'Select face '+id,exact:true}).check();
    await page.getByRole('link',{name:'Open face '+chosen[1]+' source media',exact:true}).click();
    await page.getByRole('dialog',{name:'Media detail',exact:true}).waitFor();
    await page.getByRole('button',{name:'Back to results',exact:true}).click();
    await page.waitForURL('**/orphanfaces');
    for(const id of chosen) assert.equal(await page.getByRole('checkbox',{name:'Select face '+id,exact:true}).getAttribute('aria-checked'),'true');
    assert.equal(await page.locator('[data-face-id]').count(),ids.length);
    await page.getByRole('link',{name:'Open face '+chosen[0]+' source media',exact:true}).click();
    await page.getByRole('dialog',{name:'Media detail',exact:true}).waitFor();
    await page.goBack(); await page.waitForURL('**/orphanfaces');
    for(const id of chosen) assert.equal(await page.getByRole('checkbox',{name:'Select face '+id,exact:true}).getAttribute('aria-checked'),'true');
    await page.screenshot({path:path.join(output,'face-selection.png')});
  });
  await check('narrow face grid stays reachable and restores scroll after viewing',async()=>{
    await page.setViewportSize({width:1024,height:700});
    await page.goto(base+'/orphanfaces'); await page.locator('[data-face-id]').first().waitFor();
    await page.getByRole('button',{name:'Load more',exact:true}).scrollIntoViewIfNeeded().catch(()=>{});
    await page.locator('[data-face-id="125"]').waitFor();
    await page.getByRole('checkbox',{name:'Select face 145',exact:true}).check();
    await page.locator('[data-face-id="125"]').evaluate(el=>el.scrollIntoView({block:'start'}));
    await page.getByRole('checkbox',{name:'Select face 125',exact:true}).check();
    const source=page.getByRole('link',{name:'Open face 125 source media',exact:true});
    await source.scrollIntoViewIfNeeded(); const scroll=await page.evaluate(()=>scrollY);
    await source.click(); await page.getByRole('button',{name:'Back to results',exact:true}).click();
    await page.waitForURL('**/orphanfaces');
    await page.waitForFunction(y=>Math.abs(scrollY-y)<30,scroll);
    assert.equal(await page.getByRole('checkbox',{name:'Select face 125',exact:true}).getAttribute('aria-checked'),'true');
    await page.setViewportSize({width:1440,height:900});
  });
  await check('person special filters expand beneath the toolbar and stay active when collapsed',async()=>{
    await page.goto(base+'/person/1'); await page.locator('.person-tab [data-media-id]').first().waitFor();
    assert(await page.locator('#person-media-filters').isHidden());
    await filters().click();
    await page.getByLabel('Also including',{exact:true}).fill('Search Person 02');
    await page.getByRole('option',{name:'Search Person 02',exact:true}).click();
    await page.waitForFunction(()=>document.querySelectorAll('.person-tab [data-media-id]').length===6);
    await filters().click(); assert(await page.locator('#person-media-filters').isHidden());
    assert.equal(await filters().getAttribute('aria-expanded'),'false');
    assert.equal(await page.locator('.person-tab [data-media-id]').count(),6);
  });
  await check('suggested faces have an accessible meter below the portrait',async()=>{
    await page.getByRole('tab',{name:'Faces',exact:true}).click();
    await page.getByRole('tab',{name:'Suggested',exact:true}).click();
    const tile = page.locator('.face-tile').first(); await tile.getByRole('meter').waitFor();
    const image = await tile.locator('.face-pick').boundingBox();
    const meter = await tile.getByRole('meter').boundingBox();
    assert(meter.y >= image.y + image.height); assert.equal(await tile.locator('.face-score').count(),0);
    await page.screenshot({path:path.join(output,'face-similarity.png')});
  });
  await check('close-match confirmation explains threshold and sends only the reviewed IDs',async()=>{
    await page.getByRole('tab',{name:'Similar People',exact:true}).click();
    const merge = page.getByRole('button',{name:/^Merge all close matches/});
    await merge.waitFor(); await page.waitForFunction(()=>!Array.from(document.querySelectorAll('button')).find(b=>b.textContent.startsWith('Merge all close matches')).disabled);
    const threshold = settings.face_recognition.person_merge_percent_similarity;
    const candidates = (await api('/api/person/1/similarities')).filter(p=>p.similarity>=threshold);
    await merge.click(); const dialog = page.getByRole('dialog',{name:'Merge similar people?',exact:true});
    assert((await dialog.innerText()).includes('at least '+threshold+'% similarity'));
    assert.equal(await dialog.locator('li').count(),candidates.length);
    let sent;
    await context.route('**/api/person/1/merge-multiple',route=>{sent=route.request().postDataJSON();return route.fulfill({json:{merged_ids:[],skipped_ids:[]}});});
    await dialog.getByRole('button',{name:'Confirm',exact:true}).click(); await dialog.waitFor({state:'hidden'});
    assert.deepEqual(sent.source_ids,candidates.map(p=>p.id));
    await context.unroute('**/api/person/1/merge-multiple');
  });
  await check('library filters, server ordering, URL restore and clear',async()=>{
    await page.goto(base+'/videos'); await page.locator('[data-media-id]').first().waitFor();
    await page.getByLabel('Sort by',{exact:true}).selectOption('duration_asc');
    await page.waitForURL('**/videos?sort=duration_asc');
    await filters().click(); await page.getByLabel('Minimum length (seconds)',{exact:true}).fill('3');
    await page.getByRole('button',{name:'Apply filters',exact:true}).click();
    await page.getByRole('heading',{name:'No videos found',exact:true}).waitFor();
    await page.reload(); await page.getByRole('heading',{name:'No videos found',exact:true}).waitFor();
    await filters().click(); assert.equal(await page.getByLabel('Minimum length (seconds)',{exact:true}).inputValue(),'3');
    await page.getByRole('button',{name:'Clear filters',exact:true}).click(); await page.locator('[data-media-id]').first().waitFor();
    assert.equal(new URL(page.url()).searchParams.get('sort'),'duration_asc');
    await page.goto(base+'/images'); await page.locator('[data-media-id]').first().waitFor();
    assert((await page.getByLabel('Sort by',{exact:true}).locator('option').count())>=10);
    await filters().click(); await page.getByLabel('Minimum resolution (MP)',{exact:true}).fill('1');
    await page.getByRole('button',{name:'Apply filters',exact:true}).click(); await page.getByRole('heading',{name:'No images found',exact:true}).waitFor();
    assert.equal(new URL(page.url()).searchParams.get('min_pixels'),'1000000');
    await page.getByRole('button',{name:'Clear filters',exact:true}).click(); await page.locator('[data-media-id]').first().waitFor();
    await page.screenshot({path:path.join(output,'library-filters.png')});
  });
  await check('expanded filters fit mobile layout',async()=>{
    await page.setViewportSize({width:390,height:844});
    await page.goto(base+'/videos'); await page.locator('[data-media-id]').first().waitFor(); await filters().click();
    assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:path.join(output,'filters-mobile.png')});
  });
  assert.deepEqual(errors,[]);
} finally {
  await writeFile(path.join(output,'report.json'),JSON.stringify({results,errors},null,2)); await browser.close();
}
console.log(`${results.filter(r=>r.status==='passed').length}/${results.length} follow-up groups passed`);
if(errors.length||results.some(r=>r.status!=='passed')) process.exitCode=1;
