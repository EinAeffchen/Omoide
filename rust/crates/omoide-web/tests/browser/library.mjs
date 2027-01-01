// P5-5 acceptance: installed Chrome, real Rust APIs and synthetic isolated data.
import assert from 'node:assert/strict';
import {contractSettings} from './contract.mjs';
import {mkdir,readFile,writeFile} from 'node:fs/promises';
import {execFileSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
const {chromium}=await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const root=fileURLToPath(new URL('../../../../../',import.meta.url));
const base=process.env.OMOIDE_WEB_TEST_URL || 'http://127.0.0.1:8136';
const output=process.env.OMOIDE_WEB_TEST_OUTPUT || path.join(root,'out/web-smoke/p5-5/browser');await mkdir(output,{recursive:true});
const settings=await contractSettings(base);
assert.equal(path.resolve(settings.general.data_dir).toLowerCase(),path.resolve(root,'out/web-smoke/p5-5/appdata/omoide').toLowerCase(),'Refusing writes outside P5-5 disposable profile');
assert.equal(settings.general.media_dirs.length,0);
const metadata=JSON.parse(await readFile(path.join(root,'out/web-smoke/p5-5/fixture.json'),'utf8'));
const python=process.env.OMOIDE_TEST_PYTHON || path.join(root,'.venv',process.platform==='win32'?'Scripts/python.exe':'bin/python');
function fixture(mode){execFileSync(python,[fileURLToPath(new URL('./library-fixture.py',import.meta.url)),mode],{encoding:'utf8'});}
fixture('restore-favorites');
const browser=await chromium.launch({channel:'chrome',headless:process.env.HEADED!=='1'});
const context=await browser.newContext({locale:'en-US',viewport:{width:1440,height:1000}});const page=await context.newPage();page.setDefaultTimeout(12000);
const errors=[],results=[],requests=[];
page.on('pageerror',e=>errors.push(e.message));page.on('request',r=>requests.push({url:r.url(),method:r.method(),body:r.postData()}));
await context.route('**/api/tasks/**',route=>route.continue({headers:{...route.request().headers(),'x-omoide-contract-tasks':'skip'}}));
const gallery=()=>page.getByRole('region',{name:'Media gallery',exact:true});
const cards=()=>page.locator('.recent-media .media-card,.library-page > .ui-infinite-list .media-card');
const card=id=>page.locator(`[data-media-id="${id}"]`).first();
async function loaded(n=1){await page.waitForFunction(n=>document.querySelectorAll('.media-grid [data-media-id]').length>=n,n);}
async function go(url){await page.goto(base+url);await loaded();}
async function count(n){await page.waitForFunction(n=>document.querySelectorAll('.media-grid [data-media-id]').length===n,n);}
async function check(name,action){try{await action();results.push({name,status:'passed'});console.log(`PASS ${name}`);}catch(error){results.push({name,status:'failed',error:error.stack||String(error)});console.error(`FAIL ${name}: ${error.message}`);await page.screenshot({path:path.join(output,`failure-${results.length}.png`),fullPage:true});}}
try{
  await check('image cursor pagination, real thumbnails and cached back navigation',async()=>{
    await go('/images');await count(50);
    assert.equal(await page.locator('.media-grid [data-media-id]').first().getAttribute('data-media-id'),'124');
    await card(124).locator('img').evaluate(el=>el.decode());
    assert.equal(await card(124).locator('img').evaluate(el=>el.complete && el.naturalWidth>0),true);
    await page.screenshot({path:path.join(output,'images-dark.png')});
    await page.getByRole('button',{name:'Load more',exact:true}).scrollIntoViewIfNeeded();await count(100);
    assert.equal(new Set(await page.locator('.media-grid [data-media-id]').evaluateAll(els=>els.map(el=>el.dataset.mediaId))).size,100);
    const destination=page.locator('.media-grid [data-media-id]').nth(60);await destination.scrollIntoViewIfNeeded();
    const before=await page.evaluate(()=>scrollY);assert(before>500);
    const listRequests=requests.filter(r=>r.url.includes('/api/media/images')).length;
    await destination.getByRole('link').click();await page.getByRole('dialog',{name:'Media detail',exact:true}).waitFor();await page.goBack();await count(100);
    assert.equal(requests.filter(r=>r.url.includes('/api/media/images')).length,listRequests);
    assert(await page.evaluate(()=>scrollY)>500,'cached scroll not restored');
  });
  await check('sort preference, shareable URLs and query encoding',async()=>{
    await page.getByLabel('Sort by',{exact:true}).selectOption('latest');await count(50);
    assert.equal(new URL(page.url()).searchParams.get('sort'),'latest');
    assert.equal(await page.locator('.media-grid [data-media-id]').first().getAttribute('data-media-id'),'1');
    await card(1).locator('img').evaluate(el=>el.decode());
    assert.equal(await card(1).locator('img').evaluate(el=>el.complete && el.naturalWidth>0),true);
    assert.equal(await page.evaluate(()=>localStorage.getItem('mediaSortOrder')),'latest');
    await page.getByRole('link',{name:'Videos',exact:true}).first().click();await loaded();
    await page.getByRole('heading',{name:'Videos',exact:true}).waitFor();
    assert.equal(await page.getByLabel('Sort by',{exact:true}).inputValue(),'latest');
    await go('/images?sort=newest');assert.equal(await page.getByLabel('Sort by',{exact:true}).inputValue(),'newest');
  });
  await check('favorite mutation, failure recovery and favorites gallery',async()=>{
    await go('/images?sort=newest');
    const toggle=card(124).getByRole('button',{name:'Add to favorites',exact:true});await toggle.click();
    await card(124).getByRole('button',{name:'Remove from favorites',exact:true}).waitFor();
    assert.equal((await fetch(`${base}/api/media/124`).then(r=>r.json())).media.is_favorite,true);
    await page.route('**/api/media/124/favorite',route=>route.fulfill({status:503,json:{detail:'Favorite unavailable'}}));
    await card(124).getByRole('button',{name:'Remove from favorites',exact:true}).click();await page.getByRole('alert').filter({hasText:'Favorite unavailable'}).waitFor();
    assert.equal(await card(124).getByRole('button',{name:'Remove from favorites',exact:true}).isEnabled(),true);
    await page.unroute('**/api/media/124/favorite');
    await page.getByRole('link',{name:'Favorites',exact:true}).first().click();await count(5);assert.equal(await card(124).count(),1);
    await page.getByRole('link',{name:'Images',exact:true}).first().click();await loaded();
  });
  await check('keyboard selection, existing album, processor selection and busy guards',async()=>{
    await go('/images?sort=newest');
    await page.getByRole('button',{name:'Select',exact:true}).click();
    await card(124).getByRole('checkbox').focus();await page.keyboard.press('Space');
    await card(123).getByRole('checkbox').click();
    const toolbar=page.getByRole('toolbar',{name:'Selected media actions',exact:true});await toolbar.getByText('2 selected',{exact:true}).waitFor();
    await toolbar.getByRole('button',{name:'Rerun Processors',exact:true}).click();
    const dialog=page.getByRole('dialog',{name:'Rerun Processors',exact:true});await dialog.getByRole('checkbox',{name:'Face Detection',exact:true}).uncheck();await dialog.getByRole('checkbox',{name:'EXIF Data',exact:true}).check();
    await dialog.getByRole('button',{name:'Run',exact:true}).click();await dialog.waitFor({state:'hidden'});
    const request=requests.findLast(r=>r.url.endsWith('/api/tasks/run_processors_for_media'));
    assert.deepEqual(JSON.parse(request.body),{media_ids:[124,123],processor_names:['exif']});
    await toolbar.getByRole('button',{name:'Add to Album',exact:true}).click();
    const album=page.getByRole('dialog',{name:'Add 2 items to album',exact:true});await album.getByRole('button',{name:'Summer & Sea (2)',exact:true}).click();await album.waitFor({state:'hidden'});
    assert.equal((await fetch(`${base}/api/albums/7`).then(r=>r.json())).media_count,4);
    assert.equal(await toolbar.count(),0);
  });
  await check('create album retry retains the created album after partial failure',async()=>{
    await go('/images?sort=newest');
    await page.getByRole('button',{name:'Select',exact:true}).click();await card(122).getByRole('checkbox').click();
    await page.getByRole('toolbar').getByRole('button',{name:'Add to Album',exact:true}).click();
    const dialog=page.getByRole('dialog',{name:'Add 1 items to album',exact:true});
    const name=`Chrome album ${Date.now()}`;await dialog.getByLabel('New album name',{exact:true}).fill(name);
    let fail=true;
    await page.route(/\/api\/albums\/\d+\/media$/,route=>fail?route.fulfill({status:503,json:{detail:'Fixture add failed'}}):route.continue());
    await dialog.getByLabel('New album name',{exact:true}).press('Enter');await dialog.getByRole('alert').filter({hasText:'Album created. Adding items failed:'}).waitFor();
    fail=false;await dialog.getByRole('button',{name:'Create and add',exact:true}).click();await dialog.waitFor({state:'hidden'});
    const albums=await fetch(`${base}/api/albums`).then(r=>r.json());assert.equal(albums.filter(a=>a.name===name).length,1);assert.equal(albums.find(a=>a.name===name).media_count,1);
    await page.unroute(/\/api\/albums\/\d+\/media$/);
  });
  await check('previous and next in the home strips, memories across years',async()=>{
    await page.goto(base+'/');const memories=page.locator('.memories-groups section'),detail=page.getByRole('dialog',{name:'Media detail',exact:true});await memories.nth(1).waitFor();
    const older=await memories.nth(1).locator('[data-media-id]').first().getAttribute('data-media-id');
    await memories.nth(0).getByRole('link').last().click();await detail.getByText('12 / 24',{exact:true}).waitFor();
    await detail.getByRole('button',{name:'Next media',exact:true}).click();await detail.getByText('13 / 24',{exact:true}).waitFor();assert.equal(new URL(page.url()).pathname,`/medium/${older}`);
    await page.goBack();await memories.nth(1).waitFor();
    const favorites=page.getByRole('region',{name:'Favorites',exact:true}).locator('[data-media-id]');await favorites.nth(1).waitFor();const total=await favorites.count();
    await favorites.first().getByRole('link').click();await detail.getByText(`1 / ${total}`,{exact:true}).waitFor();await page.goBack();await favorites.first().waitFor();
  });
  await check('home widget configuration, memories, albums and statistics',async()=>{
    await page.goto(base+'/');await page.getByRole('heading',{name:'Your library',exact:true}).waitFor();await loaded(100);
    await page.getByRole('heading',{name:'Statistics',exact:true}).waitFor();
    for(const heading of ['On this day','Recent Media','Favorites','Albums'])assert.equal(await page.getByRole('heading',{name:heading,exact:true}).isVisible(),true);
    assert.equal(await page.locator('.stat-tiles').getByText('100',{exact:true}).isVisible(),true);
    await page.getByRole('button',{name:'Minimize memories',exact:true}).click();assert.equal(await page.locator('.memories-groups').count(),0);
    await page.reload();await page.getByRole('button',{name:'Expand memories',exact:true}).waitFor();
    assert.equal(await page.evaluate(()=>localStorage.getItem('otd_collapsed')),'true');
    assert.equal(await page.evaluate(()=>localStorage.getItem('home_widgets_v1')),null);
    await page.evaluate(()=>scrollTo(0,0));await page.screenshot({path:path.join(output,'home-dark.png')});
  });
  await check('folder and camera filters preserve Unicode and reserved characters',async()=>{
    const query=new URLSearchParams({view:'folders',folder:metadata.folder});await page.goto(`${base}/?${query}`);await loaded();
    await page.getByRole('navigation',{name:'Folder breadcrumb',exact:true}).waitFor();
    const currentFolder=new URL(page.url()).searchParams.get('folder');assert.equal(currentFolder,metadata.folder);
    assert(requests.some(r=>r.url.includes('/api/media/?') && new URL(r.url).searchParams.get('folder')===metadata.folder && new URL(r.url).searchParams.get('recursive')==='false'));
    await page.getByLabel('Camera',{exact:true}).selectOption({label:'Canon EOS & R (63)'});await loaded();
    await page.waitForFunction(()=>new URL(location.href).searchParams.get('cam_model')==='EOS & R');
    assert.equal(new URL(page.url()).searchParams.get('folder'),metadata.folder);
    await page.getByRole('button',{name:'Up one level',exact:true}).click();await page.waitForFunction(folder=>new URL(location.href).searchParams.get('folder')!==folder,metadata.folder);
    await page.getByLabel('View mode',{exact:true}).selectOption('grid');await loaded();
    assert.equal(new URL(page.url()).searchParams.has('folder'),false);
  });
  await check('pagination retry keeps loaded items, and stale filter responses are discarded',async()=>{
    await page.goto(base+'/images?sort=newest');await count(50);
    let unavailable=true;
    await page.route('**/api/media/images?**',route=>new URL(route.request().url()).searchParams.has('cursor') && unavailable?route.fulfill({status:503,json:{detail:'Next page temporarily unavailable'}}):route.continue());
    await page.getByRole('button',{name:'Load more',exact:true}).scrollIntoViewIfNeeded();await page.getByRole('alert').filter({hasText:'Next page temporarily unavailable'}).waitFor();assert.equal(await page.locator('.media-grid [data-media-id]').count(),50);
    unavailable=false;await page.getByRole('button',{name:'Try again',exact:true}).click();await count(100);await page.unroute('**/api/media/images?**');
    let release;const held=new Promise(resolve=>{release=resolve;});
    await page.route('**/api/media/images?sort=latest',async route=>{await held;await route.continue().catch(()=>{});});
    await page.getByLabel('Sort by',{exact:true}).selectOption('latest');await page.getByLabel('Sort by',{exact:true}).selectOption('newest');release();await count(100);
    assert.equal(await page.locator('.media-grid [data-media-id]').first().getAttribute('data-media-id'),'124');await page.unroute('**/api/media/images?sort=latest');
  });
  await check('video hover lifecycle, drag payload and broken image fallback',async()=>{
    await go('/videos?sort=newest');const video=card(125);await video.getByRole('link').hover();await video.locator('video').waitFor();
    assert.equal(await video.locator('video').evaluate(el=>el.muted && el.loop && el.playsInline),true);
    await page.getByRole('heading',{name:'Videos',exact:true}).hover();await video.locator('video').waitFor({state:'hidden'});
    await go('/images?sort=latest');
    const transfer=await page.evaluateHandle(()=>new DataTransfer());await card(1).getByRole('link').dispatchEvent('dragstart',{dataTransfer:transfer});
    assert((await transfer.evaluate(t=>t.getData('text/uri-list'))).includes('file:///'));
    await card(1).locator('img').dispatchEvent('error');await card(1).locator('.media-image-error').waitFor();
  });
  await check('task completion refresh prompt and narrow/read-only layouts',async()=>{
    fixture('complete-scan');await page.evaluate(()=>document.dispatchEvent(new Event('visibilitychange')));await page.getByRole('button',{name:'New items — Refresh',exact:true}).waitFor();
    await page.getByRole('button',{name:'New items — Refresh',exact:true}).click();await loaded();
    await page.getByRole('button',{name:'Switch to light theme',exact:true}).click();await page.setViewportSize({width:390,height:844});
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
    await page.screenshot({path:path.join(output,'images-mobile-light.png')});
    const ctx=await browser.newContext({locale:'en-US',viewport:{width:390,height:844}});const tab=await ctx.newPage();tab.on('pageerror',e=>errors.push(e.message));
    await ctx.route(`${base}/images`,async route=>{const response=await route.fetch();let body=await response.text();body=body.replace(/("VITE_API_PRESENTATION_MODE"\s*:\s*)"[^"]*"/,'$1"true"');await route.fulfill({response,body});});
    await tab.goto(base+'/images');await tab.locator('.media-card').first().waitFor();
    assert.equal(await tab.getByRole('button',{name:'Select',exact:true}).count(),0);assert.equal(await tab.locator('button.media-favorite').count(),0);assert.equal(await tab.getByRole('toolbar',{name:'Selected media actions',exact:true}).count(),0);
    await ctx.close();
  });
  assert.deepEqual(errors,[],'Uncaught Chrome errors');
}finally{await writeFile(path.join(output,'report.json'),JSON.stringify({browser:await browser.version(),results,errors,requests},null,2));await browser.close();}
console.log(`${results.filter(r=>r.status==='passed').length}/${results.length} library groups passed`);if(results.some(r=>r.status!=='passed') || errors.length)process.exitCode=1;
