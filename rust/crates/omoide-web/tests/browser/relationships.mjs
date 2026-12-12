// U9: read-only browser checks against an explicitly isolated synthetic profile.
import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
const {chromium} = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const root = fileURLToPath(new URL('../../../../../', import.meta.url));
const base = process.env.OMOIDE_WEB_TEST_URL || 'http://127.0.0.1:8147';
const output = process.env.OMOIDE_WEB_TEST_OUTPUT || path.join(root, 'out/web-smoke/u9/browser');
const config = await fetch(base+'/api/config/').then(r=>r.json());
assert(path.resolve(config.general.data_dir).toLowerCase().startsWith(path.resolve(root,'out/web-smoke/').toLowerCase()+path.sep));
assert.deepEqual(config.general.media_dirs, []);
await mkdir(output, {recursive:true});
const browser = await chromium.launch({channel:'chrome', headless:true});
const context = await browser.newContext({viewport:{width:1440,height:1100},reducedMotion:'reduce'});
const page = await context.newPage();
page.setDefaultTimeout(15000);
await page.addInitScript(()=>{localStorage.setItem('language','en');localStorage.setItem('themeMode','dark');});
const errors = [], results = [], reads = [];
page.on('pageerror', error=>errors.push(error.message));
page.on('request', request=>{if(request.url().includes('/relationships')) reads.push(request.url());});
const graph = page.getByRole('region',{name:'Person relationships',exact:true});
const workspace = page.locator('.relationship-workspace');
async function ready() {await graph.locator(':scope[data-state="ready"]').waitFor();}
async function check(name, action) {
  try {await action(); results.push({name,status:'passed'}); console.log('PASS '+name);}
  catch(error) {results.push({name,status:'failed',error:error.stack}); console.error('FAIL '+name+': '+error.message); await page.screenshot({path:path.join(output,`failure-${results.length}.png`)});}
}
async function openGraph() {
  await page.goto(base+'/person/1');
  await page.getByRole('tab',{name:'Relationship Graph',exact:true}).click();
  await ready();
}
try {
  await check('real dense graph, direct default, quiet labels and accessible directory',async()=>{
    await openGraph();
    assert.equal(await page.getByLabel('Connection depth',{exact:true}).inputValue(),'1');
    assert(reads.some(url=>new URL(url).searchParams.get('depth')==='1'));
    assert(Number(await graph.getAttribute('data-node-count'))>40,'requires a dense synthetic graph');
    assert(Number(await graph.getAttribute('data-zoom'))>0.2,'layout outliers must not shrink portraits into dots');
    assert.equal(await graph.getAttribute('data-label-mode'),'on-highlight');
    await page.getByText('People in this view',{exact:true}).click();
    assert.equal(await workspace.locator('.relationship-people a').count(),Number(await graph.getAttribute('data-node-count')));
    await page.screenshot({path:path.join(output,'dense-dark.png'),fullPage:true});
  });
  await check('zoom, fit and display toggles preserve viewport without API reads',async()=>{
    const beforeReads=reads.length, initial=Number(await graph.getAttribute('data-zoom'));
    await page.getByRole('button',{name:'Zoom in',exact:true}).click();
    await page.waitForFunction(initial=>Number(document.querySelector('[data-node-count]').dataset.zoom)>initial,initial);
    const zoomed=Number(await graph.getAttribute('data-zoom'));
    await page.getByText('Display options',{exact:true}).click();
    await page.getByRole('switch',{name:'Show edge weights',exact:true}).check();
    await page.waitForTimeout(300);
    assert.equal(Number(await graph.getAttribute('data-zoom')),zoomed);
    await page.getByRole('button',{name:'Zoom out',exact:true}).click();
    await page.waitForFunction(zoomed=>Number(document.querySelector('[data-node-count]').dataset.zoom)<zoomed,zoomed);
    await page.getByRole('button',{name:'Fit graph',exact:true}).click();
    await page.waitForTimeout(200);
    assert.equal(reads.length,beforeReads);
  });
  await check('keyboard-accessible persistent highlight and local photo threshold',async()=>{
    await page.getByLabel('Highlight person',{exact:true}).selectOption('3');
    await page.waitForFunction(()=>document.querySelector('[data-node-count]').dataset.focusId==='3');
    const beforeReads=reads.length, before=Number(await graph.getAttribute('data-node-count'));
    await page.getByLabel('Minimum shared photos',{exact:true}).fill('13');
    await page.getByLabel('Minimum shared photos',{exact:true}).press('Tab');
    await page.waitForFunction(before=>Number(document.querySelector('[data-node-count]').dataset.nodeCount)<before,before);
    assert.equal(reads.length,beforeReads);
    assert.equal(await graph.getAttribute('data-label-mode'),'all');
    assert.equal(await page.getByLabel('Highlight person',{exact:true}).inputValue(),'');
    await page.screenshot({path:path.join(output,'filtered-dark.png'),fullPage:true});
    await page.getByLabel('Connection depth',{exact:true}).selectOption('2');
    await page.waitForFunction(()=>document.querySelector('#relationship-weight').value==='1');
    await page.waitForTimeout(300);
    assert(reads.some(url=>new URL(url).searchParams.get('depth')==='2'));
  });
  await check('light mobile layout, resizing preserves graph and cleanup',async()=>{
    await page.getByRole('button',{name:'Switch to light theme',exact:true}).click();
    await page.setViewportSize({width:390,height:844});
    await page.waitForTimeout(500);
    assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    assert(await page.getByRole('button',{name:'Fit graph',exact:true}).isVisible());
    await page.getByRole('button',{name:'Fit graph',exact:true}).click();
    await page.screenshot({path:path.join(output,'dense-mobile-light.png'),fullPage:true});
    await page.getByRole('tab',{name:'Faces',exact:true}).click();
    assert.equal(await graph.count(),0);
    await page.waitForTimeout(300);
    assert.deepEqual(errors,[]);
  });
  // Empty and failed responses are explicit transport fixtures. Dense-graph
  // rendering, filtering, depth requests and navigation above use actual APIs.
  await check('isolated root, empty filter and retryable relationship error',async()=>{
    await page.setViewportSize({width:1440,height:1100});
    await context.route('**/api/person/1/relationships?*',r=>r.fulfill({json:{root_id:1,max_depth:1,nodes:[{id:1,name:'Isolated root',depth:0,profile_thumbnail:null}],edges:[]}}));
    await openGraph();
    assert.equal(await graph.getAttribute('data-node-count'),'1');
    await page.getByText('No relationships at this filter.',{exact:true}).waitFor();
    await context.unroute('**/api/person/1/relationships?*');
    await context.route('**/api/person/1/relationships?*',r=>r.fulfill({status:503,json:{detail:'Relationship service unavailable'}}));
    await page.getByText('Display options',{exact:true}).click();
    await page.getByRole('button',{name:'Refresh relationships',exact:true}).click();
    await workspace.getByRole('alert').getByText('Relationship service unavailable',{exact:true}).waitFor();
    await context.unroute('**/api/person/1/relationships?*');
    await page.getByRole('button',{name:'Refresh relationships',exact:true}).click();
    await ready();
    assert(Number(await graph.getAttribute('data-node-count'))>1);
    assert.deepEqual(errors,[]);
  });
  await check('accessible person links navigate to the actual person page',async()=>{
    await page.getByText('People in this view',{exact:true}).click();
    await workspace.locator('.relationship-people a[href="/person/2"]').click();
    await page.waitForURL('**/person/2');
    await page.locator('.person-hero h1').getByText('Search Person 02',{exact:true}).waitFor();
    assert.equal(await graph.count(),0);
    assert.deepEqual(errors,[]);
  });
} finally {
  await writeFile(path.join(output,'report.json'),JSON.stringify({base,results,errors},null,2));
  await browser.close();
}
if(results.some(r=>r.status==='failed')) process.exitCode=1;
