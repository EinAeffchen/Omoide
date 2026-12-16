// P5-9. Real Rust APIs; external map tiles/place search are deterministic fixtures.
import assert from 'node:assert/strict';
import {contractSettings} from './contract.mjs';
import {mkdir,writeFile} from 'node:fs/promises';
import {execFileSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
const {chromium}=await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const root=fileURLToPath(new URL('../../../../../',import.meta.url));
const base=process.env.OMOIDE_WEB_TEST_URL || 'http://127.0.0.1:8136';
const output=process.env.OMOIDE_WEB_TEST_OUTPUT || path.join(root,'out/web-smoke/p5-9/browser');await mkdir(output,{recursive:true});
const settings=await contractSettings(base);assert.equal(path.resolve(settings.general.data_dir).toLowerCase(),path.resolve(root,'out/web-smoke/p5-9/appdata/omoide').toLowerCase());assert.deepEqual(settings.general.media_dirs,[]);assert.equal(settings.general.write_location_to_files,false);
const python=process.env.OMOIDE_TEST_PYTHON || path.join(root,'.venv',process.platform==='win32'?'Scripts/python.exe':'bin/python');
function fixture(mode){execFileSync(python,[fileURLToPath(new URL('./organize-fixture.py',import.meta.url)),mode]);}fixture('reset');
const browser=await chromium.launch({channel:'chrome',headless:process.env.HEADED!=='1'});
const context=await browser.newContext({locale:'en-US',viewport:{width:1440,height:1000}});
async function install(ctx){await ctx.route('**/api/**',r=>r.continue({headers:{...r.request().headers(),'x-omoide-contract-tasks':'skip'}}));await ctx.route('https://*.tile.openstreetmap.org/**',r=>r.fulfill({contentType:'image/svg+xml',body:'<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256"><rect width="256" height="256" fill="#cdd7da"/><path d="M0 128H256M128 0V256" stroke="#b6c3c6"/></svg>'}));await ctx.route('https://nominatim.openstreetmap.org/search?*',r=>r.fulfill({json:[{display_name:'Fixture Tokyo 旅行',lat:'35.68',lon:'139.76',boundingbox:['35.67','35.69','139.75','139.77']}]}));}
await install(context);const page=await context.newPage();page.setDefaultTimeout(12000);const errors=[],requests=[],results=[];
page.on('pageerror',e=>errors.push(e.message));page.on('request',r=>requests.push({url:r.url(),method:r.method(),body:r.postData()}));
const api=p=>fetch(base+p,{headers:{'x-omoide-contract-tasks':'skip'}}).then(r=>r.json());
async function check(name,fn){try{await fn();results.push({name,status:'passed'});console.log('PASS '+name);}catch(e){results.push({name,status:'failed',error:e.stack});console.error('FAIL '+name+': '+e.message);await page.screenshot({path:path.join(output,'failure-'+results.length+'.png'),fullPage:true});}}
async function confirm(name,label='Confirm'){const d=page.getByRole('dialog',{name,exact:true});await d.getByRole('button',{name:label,exact:true}).click();await d.waitFor({state:'hidden'});}
async function media(){await page.locator('main [data-media-id]').first().waitFor();}
try{
 await check('album list/detail, cursor media and navigation return',async()=>{
  await page.goto(base+'/albums');await page.getByRole('link',{name:/Fixture album/}).click();await media();await page.getByRole('heading',{name:'Fixture album',exact:true}).waitFor();const initial=await page.locator('[data-media-id]').count();assert(initial>0);const more=page.getByRole('button',{name:'Load more',exact:true});if(await more.count())await more.scrollIntoViewIfNeeded();await page.waitForFunction(()=>document.querySelectorAll('[data-media-id]').length===70);
  await page.locator('[data-media-id="1"]').getByRole('link').click();await page.getByRole('dialog',{name:'Media detail',exact:true}).waitFor();await page.getByRole('button',{name:'Back to results',exact:true}).click();await page.waitForURL('**/album/1');await media();await page.screenshot({path:path.join(output,'album-dark.png')});
 });
 await check('album create, rename and delete retain files with modal error retry',async()=>{
  await page.goto(base+'/albums');await page.getByRole('button',{name:'New Album',exact:true}).click();let d=page.getByRole('dialog',{name:'New Album',exact:true});assert(await d.getByRole('button',{name:'Create album',exact:true}).isDisabled());await d.getByLabel('Album name',{exact:true}).fill('New 旅行 album');await confirm('New Album','Create album');const album=(await api('/api/albums')).find(a=>a.name==='New 旅行 album');assert(album);await page.getByRole('link',{name:/New 旅行 album/}).click();await page.getByRole('button',{name:'Rename album',exact:true}).click();d=page.getByRole('dialog',{name:'Rename album',exact:true});await d.getByLabel('Album name',{exact:true}).fill('Renamed album');await context.route(`**/api/albums/${album.id}`,r=>r.request().method()==='PATCH'?r.fulfill({status:503,json:{detail:'Album fixture unavailable'}}):r.fallback());await d.getByRole('button',{name:'Confirm',exact:true}).click();await d.getByRole('alert').waitFor();await context.unroute(`**/api/albums/${album.id}`);await confirm('Rename album');await page.getByRole('heading',{name:'Renamed album',exact:true}).waitFor();await page.getByRole('button',{name:'Delete album',exact:true}).click();await confirm('Delete album?');await page.waitForURL('**/albums');assert.equal((await api('/api/media/?limit=100')).items.length,80);
 });
 await check('album add flow enables selection; removal freezes IDs and clears on success',async()=>{
  await page.goto(base+'/album/1');await media();await page.getByRole('button',{name:'Add media',exact:true}).click();await page.waitForURL(url=>url.pathname==='/images');await media();await page.locator('[data-media-id="1"] [role="checkbox"]').click();await page.getByRole('link',{name:'Albums',exact:true}).click();await page.getByRole('link',{name:/Fixture album/}).click();await media();await page.getByRole('button',{name:'Remove selected from album',exact:true}).click();await confirm('Remove selected from album?');assert.equal((await api('/api/albums/1')).media_count,69);assert.equal(await page.getByRole('button',{name:'Remove selected from album',exact:true}).count(),0);await page.getByRole('button',{name:'Done',exact:true}).click();
 });
 await check('events cursor paging and rebuild completion refresh',async()=>{
  await page.goto(base+'/events');await page.locator('.collection-card').first().waitFor();while(await page.locator('.collection-card').count()<65){const before=await page.locator('.collection-card').count();await page.getByRole('button',{name:'Load more',exact:true}).click();await page.waitForFunction(before=>document.querySelectorAll('.collection-card').length>before,before);}assert.equal(await page.locator('.collection-card').count(),65);await page.getByRole('button',{name:'Rebuild events',exact:true}).click();await confirm('Rebuild events');await page.getByText('Event clustering started. This page refreshes when done.',{exact:true}).waitFor();const reads=requests.filter(r=>new URL(r.url).pathname==='/api/events').length;fixture('complete-organize');await page.waitForTimeout(2300);assert(requests.filter(r=>new URL(r.url).pathname==='/api/events').length>reads);
 });
 await check('event rename and conversion navigate to a real album',async()=>{
  await page.goto(base+'/event/1');await media();await page.getByRole('button',{name:'Rename event',exact:true}).click();await page.getByRole('dialog',{name:'Rename event',exact:true}).getByLabel('Event title',{exact:true}).fill('Renamed trip 旅行');await confirm('Rename event');await page.getByRole('heading',{name:'Renamed trip 旅行',exact:true}).waitFor();await page.getByRole('button',{name:'Convert to album',exact:true}).click();await confirm('Convert event to album?');await page.waitForURL('**/album/*');await media();const id=Number(new URL(page.url()).pathname.split('/').pop());assert.equal((await api('/api/albums/'+id)).media_count,3);assert.equal((await api('/api/events/1')).detail,'Event not found');
 });
 await check('places encode Unicode city/country and preserve required empty city',async()=>{
  await page.goto(base+'/places');await page.getByRole('link',{name:/Tokyo & 旅行/}).click();await media();assert.equal(new URL(page.url()).searchParams.get('city'),'Tokyo & 旅行');assert.equal(await page.locator('[data-media-id]').count(),2);await page.goto(base+'/places');await page.getByRole('link',{name:/Unknown city/}).click();await media();assert.equal(new URL(page.url()).searchParams.get('city'),'');assert.equal(await page.locator('[data-media-id]').count(),1);assert(requests.some(r=>r.url.includes('/api/places/media?city=&country=Unknown')));
  await page.goto(base+'/places');await page.getByRole('button',{name:'Look up place names',exact:true}).click();await confirm('Look up place names');await page.getByText('Geocoding started. This page refreshes when done.',{exact:true}).waitFor();
 });
 await check('tag listing, detail filter/people and guarded deletion',async()=>{
  await page.goto(base+'/tag/1');await media();assert.equal(await page.locator('[data-media-id]').count(),1);await page.getByLabel('Media type',{exact:true}).selectOption('video');await page.getByText('No media found.',{exact:true}).waitFor();await page.getByLabel('Media type',{exact:true}).selectOption('image');await media();await page.getByRole('region',{name:'People with this tag',exact:true}).locator('[data-person-id="1"]').waitFor();await page.goto(base+'/tags');await page.locator('[data-tag-id]').first().waitFor();const more=page.getByRole('button',{name:'Load more',exact:true});if(await more.count())await more.scrollIntoViewIfNeeded();await page.waitForFunction(()=>document.querySelectorAll('[data-tag-id]').length>=60);await page.locator('[data-tag-id="65"]').getByRole('button',{name:/Delete tag/}).click();await confirm('Delete Tag?','Delete tag');assert(!(await api('/api/tags/?limit=100')).items.some(t=>t.id===65));
 });
 await check('highlights year switch cancels obsolete reads and opens detail',async()=>{
  await page.goto(base+'/highlights');await media();assert.equal(await page.getByLabel('Year',{exact:true}).inputValue(),'2024');const ids=await page.locator('[data-media-id]').evaluateAll(es=>es.map(e=>Number(e.dataset.mediaId)));assert(ids.every(id=>id%2===1));await page.getByLabel('Year',{exact:true}).selectOption('2023');await page.waitForFunction(()=>Array.from(document.querySelectorAll('[data-media-id]')).every(e=>Number(e.dataset.mediaId)%2===0)&&document.querySelector('[data-media-id]'));await page.locator('[data-media-id]').first().getByRole('link').click();await page.getByRole('dialog',{name:'Media detail',exact:true}).waitFor();await page.getByRole('button',{name:'Back to results',exact:true}).click();await page.waitForURL('**/highlights');
 });
 await check('map focus bookmark, viewport data, clusters and popup navigation',async()=>{
  await page.goto(base+'/map?lat=35.68&lng=139.76&zoom=15');const map=page.getByRole('region',{name:'Media locations',exact:true});await map.locator(':scope[data-state="ready"]').waitFor();await page.waitForFunction(()=>document.querySelector('[aria-label="Media locations"]').dataset.locationCount==='2');await map.locator('.omoide-map-cluster').click();await page.waitForFunction(()=>document.querySelectorAll('.omoide-map-marker').length===2);await map.locator('.omoide-map-marker').first().click();await page.getByRole('button',{name:/View media [12]/}).click();await page.getByRole('dialog',{name:'Media detail',exact:true}).waitFor();await page.getByRole('button',{name:'Back to results',exact:true}).click();assert.equal(new URL(page.url()).searchParams.get('zoom'),'15');await page.screenshot({path:path.join(output,'map-dark.png')});
 });
 await check('tag sorting across gallery and search, and removing the last link',async()=>{
  const sort=page.getByRole('combobox',{name:'Sort tags',exact:true});
  const firstTag=id=>page.waitForFunction(id=>document.querySelector('[data-tag-id]')?.dataset.tagId===String(id),id);
  await page.goto(base+'/tags');
  await sort.selectOption('name_asc');
  await firstTag(2);
  await sort.selectOption('usage_desc');
  await firstTag(1);
  await page.goto(base+'/searchresults?category=tag&query=search');
  await firstTag(1);
  assert.equal(await sort.inputValue(),'usage_desc');
  await sort.selectOption('usage_asc');
  await firstTag(2);
  await page.goto(base+'/tags');
  await firstTag(2);
  assert.equal(await sort.inputValue(),'usage_asc');
  const remove=page.getByRole('button',{name:'Remove tag search 旅行 & sea',exact:true});
  for(const route of ['/medium/1','/person/1']){
   await page.goto(base+route);
   await page.getByRole('tab',{name:'Tags',exact:true}).click();
   await remove.click();
   await remove.waitFor({state:'hidden'});
   assert.equal((await fetch(base+'/api/tags/1')).status,route==='/medium/1'?200:404);
  }
  assert.deepEqual((await api('/api/search/tags?query='+encodeURIComponent('旅行'))).items,[]);
 });
 await check('geotagger folder/order bookmarks and abortable external place search',async()=>{
  await page.goto(base+'/geotagger');await page.locator('.geo-media').first().waitFor();const folder=await page.locator('#geo-folder option').nth(1).getAttribute('value');await page.getByLabel('Folder',{exact:true}).selectOption(folder);await page.getByLabel('Order',{exact:true}).selectOption('path');assert.equal(new URL(page.url()).searchParams.get('folder'),folder);assert.equal(new URL(page.url()).searchParams.get('sort'),'path');await page.getByLabel('Search for a location',{exact:true}).fill('Fixture Tokyo');await page.getByRole('option',{name:'Fixture Tokyo 旅行',exact:true}).click();assert(requests.some(r=>r.url.startsWith('https://nominatim.openstreetmap.org/search?')));await page.screenshot({path:path.join(output,'geotagger-dark.png')});
 });
 await check('geotagger map selection, drag, save failure and real database-only persistence',async()=>{
  const button=page.getByRole('button',{name:'Select location for Search fixture 04.svg',exact:true});await button.click();const map=page.getByRole('region',{name:'Media locations',exact:true});const box=await map.boundingBox();await map.click({position:{x:box.width*.65,y:box.height*.55}});const confirmButton=page.getByRole('button',{name:'Save location',exact:true});await confirmButton.waitFor();const marker=map.locator('.omoide-map-selection');const m=await marker.boundingBox();await page.mouse.move(m.x+m.width/2,m.y+m.height/2);await page.mouse.down();await page.mouse.move(m.x+m.width/2+25,m.y+m.height/2+10,{steps:5});await page.mouse.up();await context.route('**/api/media/4/geolocation',r=>r.fulfill({status:503,json:{detail:'Geo fixture unavailable'}}));await confirmButton.click();await page.getByRole('alert').getByText('Geo fixture unavailable',{exact:true}).waitFor();assert(await button.isVisible());await context.unroute('**/api/media/4/geolocation');await confirmButton.click();await page.getByText('Location saved.',{exact:true}).waitFor();assert.equal(await button.count(),0);const exif=await api('/api/media/4/processors/exif');assert(Number.isFinite(exif.lat)&&Number.isFinite(exif.lon));assert.equal(exif.location_set_manually,true);
 });
 await check('write-protected geotagger uses real refusal metadata and prevents writes',async()=>{
  const guarded=process.env.OMOIDE_WEB_BLOCKED_URL || 'http://127.0.0.1:8137';const cfg=await fetch(guarded+'/api/config/').then(r=>r.json());assert.equal(cfg.general.data_dir,settings.general.data_dir);assert.equal(cfg.general.write_location_to_files,true);const p=await context.newPage();const writes=[];p.on('request',r=>{if(r.method()==='PATCH')writes.push(r.url());});await p.goto(guarded+'/geotagger');await p.locator('.geo-media').first().click();const map=p.getByRole('region',{name:'Media locations',exact:true});const box=await map.boundingBox();await map.click({position:{x:box.width*.7,y:box.height*.5}});await p.getByRole('region',{name:'Location confirmation',exact:true}).getByRole('alert').waitFor();assert(await p.getByRole('button',{name:'Save location',exact:true}).isDisabled());assert.deepEqual(writes,[]);await p.close();
 });
 await check('mobile light layouts, feature flags and read-only page writes',async()=>{
  const mobile=await browser.newContext({locale:'en-US',viewport:{width:390,height:844}});await install(mobile);const p=await mobile.newPage();await p.addInitScript(()=>localStorage.setItem('themeMode','light'));await p.goto(base+'/geotagger');await p.locator('.geo-media').first().waitFor();await p.locator('.geo-media img').first().evaluate(e=>e.decode());assert(await p.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));await p.screenshot({path:path.join(output,'geotagger-mobile-light.png'),fullPage:true});await mobile.close();
  const ro=await browser.newContext({locale:'en-US'});await install(ro);await ro.route('**/albums',async r=>{const response=await r.fetch();await r.fulfill({response,body:(await response.text()).replace(/("VITE_API_PRESENTATION_MODE"\s*:\s*)"[^"]*"/,'$1"true"')});});const q=await ro.newPage();await q.goto(base+'/albums');await q.locator('.collection-card').first().waitFor();assert.equal(await q.getByRole('button',{name:'New Album',exact:true}).count(),0);await ro.close();
  const off=await browser.newContext({locale:'en-US'});await off.route('**/event/1',async r=>{const response=await r.fetch();await r.fulfill({response,body:(await response.text()).replace(/("VITE_API_EVENTS_ENABLED"\s*:\s*)"[^"]*"/,'$1"false"')});});const o=await off.newPage();const reads=[];o.on('request',r=>{if(r.url().includes('/api/events/1'))reads.push(r.url());});await o.goto(base+'/event/1');await o.getByRole('heading',{name:'Events disabled!',exact:true}).waitFor();assert.deepEqual(reads,[]);await off.close();
 });
 assert.deepEqual(errors,[]);
}finally{await writeFile(path.join(output,'report.json'),JSON.stringify({browser:browser.version(),results,errors,requests,notes:'Real Rust APIs over synthetic fixed P5-9 profile. Public tiles and Nominatim responses stubbed. Geolocation writes database-only; second server supplies real write-refusal metadata.'},null,2));await browser.close();}
console.log(`${results.filter(r=>r.status==='passed').length}/${results.length} organize groups passed`);if(errors.length||results.some(r=>r.status!=='passed'))process.exitCode=1;
