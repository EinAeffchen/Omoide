// Release-only P5-12 benchmark. Real synthetic DB pages, assembled into one
// explicit response fixture to measure 10,000 loaded cards independently of IO.
import assert from 'node:assert/strict';
import {contractSettings} from './contract.mjs';
import {mkdir, writeFile} from 'node:fs/promises';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
const {chromium} = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const root = fileURLToPath(new URL('../../../../../', import.meta.url));
const base = process.env.OMOIDE_WEB_TEST_URL || 'http://127.0.0.1:8137';
const output = path.join(root, 'out/web-smoke/p5-12/browser');
await mkdir(output, {recursive:true});
const settings = await contractSettings(base);
assert.equal(path.resolve(settings.general.data_dir).toLowerCase(), path.resolve(root,'out/web-smoke/p5-12/appdata/omoide').toLowerCase());
assert.deepEqual(settings.general.media_dirs, []);
const items = []; let cursor;
do {
  const query = new URLSearchParams({sort:'newest',limit:'100'});
  if(cursor) query.set('cursor',cursor);
  const response = await fetch(base+'/api/media/images?'+query);
  assert(response.ok,`${response.status}: ${await response.clone().text()}`);
  const body = await response.json(); items.push(...body.items); cursor = body.next_cursor;
} while(cursor);
assert.equal(items.length, 10000); assert.equal(new Set(items.map(m=>m.id)).size,10000);
const browser = await chromium.launch({channel:'chrome',headless:true});
const context = await browser.newContext({locale:'en-US',viewport:{width:1440,height:1000}});
await context.route('**/api/**',r=>r.continue({headers:{...r.request().headers(),'x-omoide-contract-tasks':'skip'}}));
await context.route('**/api/media/images?*',r=>r.fulfill({json:{items,next_cursor:null}}));
const page = await context.newPage(); page.setDefaultTimeout(20000);
const errors=[]; page.on('pageerror',e=>errors.push(e.message));
const report={browser:browser.version(),items:items.length,notes:'Actual Rust pages from fixed synthetic P5-12 DB, assembled into one explicit transport fixture. Measures fully loaded grid, not network throughput. Installed Chrome; OS WebViews remain P6-3.'};
page.on('response',r=>{if(r.url().endsWith('.wasm'))report.wasm_encoding=r.headers()['content-encoding'];});
try {
  const start=performance.now(); await page.goto(base+'/images');
  await page.getByText('All 10000 items loaded',{exact:true}).waitFor();
  report.mount_ms=Math.round(performance.now()-start);
  assert.equal(report.wasm_encoding,'br');
  report.dom_cards=await page.locator('.media-grid .media-card').count();
  assert(report.dom_cards<100,`bounded cards: ${report.dom_cards}`);
  // Warm image decoding and layout before sampling scroll frames.
  await page.evaluate(async()=>{for(const fraction of [0,.25,.5,.75,1,0]){scrollTo(0,(document.documentElement.scrollHeight-innerHeight)*fraction);await new Promise(r=>setTimeout(r,100));}});
  report.scroll=await page.evaluate(async()=>{
    const frames=[],longTasks=[];
    const observer=new PerformanceObserver(list=>longTasks.push(...list.getEntries().map(e=>e.duration)));
    observer.observe({type:'longtask'});
    let previous=await new Promise(requestAnimationFrame);
    for(let frame=0;frame<240;frame++){
      const next=await new Promise(requestAnimationFrame);frames.push(next-previous);previous=next;
      const fraction=frame<120?frame/119:(239-frame)/119;
      scrollTo(0,(document.documentElement.scrollHeight-innerHeight)*fraction);
    }
    observer.disconnect();frames.sort((a,b)=>a-b);
    return {p50_ms:frames[120],p95_ms:frames[228],max_ms:frames.at(-1),long_tasks:longTasks.length,long_task_max_ms:Math.max(0,...longTasks),heap_mb:performance.memory?performance.memory.usedJSHeapSize/1024/1024:null};
  });
  // The toolbar is not sticky: reaching Select or Done scrolls to the top
  // and unmounts the last cards, so scroll back down after each.
  const toEnd=async()=>{await page.evaluate(()=>scrollTo(0,document.documentElement.scrollHeight));await page.locator('.media-grid [data-media-id="1"]').waitFor();};
  const last=page.locator('.media-grid [data-media-id="1"]');
  await page.getByRole('button',{name:'Select',exact:true}).click();
  await toEnd();
  const id=await last.getAttribute('data-media-id');
  await last.getByRole('checkbox').click();
  assert.equal(await last.getByRole('checkbox').getAttribute('aria-checked'),'true');
  await page.getByRole('button',{name:'Done',exact:true}).click();
  await toEnd();
  await last.getByRole('link').click();
  await page.getByRole('dialog',{name:'Media detail',exact:true}).waitFor();
  assert(new URL(page.url()).pathname.endsWith('/'+id));
  await page.getByRole('button',{name:'Previous media',exact:true}).click();
  await page.waitForURL(url=>url.pathname==='/medium/2');
  await page.getByRole('button',{name:'Back to results',exact:true}).click(); await page.getByText('All 10000 items loaded',{exact:true}).waitFor();
  await page.waitForFunction(()=>scrollY>1000);
  await last.getByRole('link').waitFor();
  await page.screenshot({path:path.join(output,'10000-grid.png')});
  report.restored_scroll=await page.evaluate(()=>scrollY);
  assert(report.restored_scroll>1000);
  await page.setViewportSize({width:390,height:844});
  await last.waitFor();
  await page.getByRole('button',{name:'Show all loaded items',exact:true}).click();
  await page.waitForFunction(()=>document.querySelectorAll('.media-grid .media-card').length===10000);
  await page.getByRole('button',{name:'Use windowed scrolling',exact:true}).click();
  await page.waitForFunction(()=>document.querySelectorAll('.media-grid .media-card').length<100);
  await page.goto(base+'/statistics');
  await page.getByRole('heading',{name:'Library statistics',exact:true}).waitFor();
  assert.deepEqual(errors,[]);
  assert(report.scroll.p95_ms<34,`scroll p95 ${report.scroll.p95_ms} ms`);
  assert(report.scroll.max_ms<150,`scroll max ${report.scroll.max_ms} ms`);
  report.status='passed';
} catch(error) {report.status='failed';report.error=error.stack;report.url=page.url();await page.screenshot({path:path.join(output,'failure.png')});process.exitCode=1;}
finally {report.errors=errors;await writeFile(path.join(output,'report.json'),JSON.stringify(report,null,2));console.log(JSON.stringify(report));await browser.close();}
