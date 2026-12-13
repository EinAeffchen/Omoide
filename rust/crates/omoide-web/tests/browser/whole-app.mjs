// P5-13: release build + real Rust APIs and actual CLIP inference. Only public
// map tiles are fixtures; no API success responses are intercepted.
import assert from 'node:assert/strict';
import {contractSettings} from './contract.mjs';
import {mkdir,readFile,writeFile} from 'node:fs/promises';
import {execFileSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
const {chromium}=await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const root=fileURLToPath(new URL('../../../../../',import.meta.url));
const base=process.env.OMOIDE_WEB_TEST_URL || 'http://127.0.0.1:8138';
const output=path.join(root,'out/web-smoke/p5-13/browser');await mkdir(output,{recursive:true});
const api=async route=>{const r=await fetch(base+route);assert(r.ok,`${route}: ${r.status}`);return r.json();};
const settings=await contractSettings(base);
assert.equal(path.resolve(settings.general.data_dir).toLowerCase(),path.resolve(root,'out/web-smoke/p5-13/appdata/omoide').toLowerCase());
assert(path.resolve(settings.general.models_dir).startsWith(path.resolve(root,'out/web-smoke/p5-13')+path.sep));assert.deepEqual(settings.general.media_dirs,[]);assert.equal(settings.scan.auto_scan,false);assert.equal(settings.processors.prefer_gpu,false);
assert.equal(settings.ai.min_search_dist,0,'Synthetic fixtures require broad search recall (max distance = 2 - setting)');
// This worker preflight does real inference; browser task launches stay skipped.
const started=await fetch(base+'/api/tasks/run_processors_for_media',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({media_ids:[1,2,3],processor_names:['embedding_extractor']})});assert(started.ok);
let mlTask=await started.json();const deadline=Date.now()+120000;
while(['pending','running'].includes(mlTask.status)&&Date.now()<deadline){await new Promise(r=>setTimeout(r,250));mlTask=await api('/api/tasks/'+encodeURIComponent(mlTask.id));}
assert.equal(mlTask.status,'completed');assert.equal(mlTask.processed,3);assert.equal(mlTask.failure_count,0);
const fixture=JSON.parse(await readFile(path.join(root,'out/web-smoke/p5-13/whole-app.json'),'utf8'));
assert(path.resolve(fixture.upload).startsWith(path.resolve(root,'out/web-smoke/p5-13')+path.sep));
const python=process.env.OMOIDE_TEST_PYTHON || path.join(root,'.venv',process.platform==='win32'?'Scripts/python.exe':'bin/python');
// Require actual normalized vectors written by the real worker, not UI fixtures.
const vectors=JSON.parse(execFileSync(python,['-c',`import json,sqlite3,struct,math,sqlite_vec
c=sqlite3.connect(${JSON.stringify(path.join(root,'out/web-smoke/p5-13/appdata/omoide/database/omoide.db'))})
c.enable_load_extension(True);sqlite_vec.load(c)
out={}
for table in ['media_embeddings','scene_embeddings']:
 rows=c.execute('SELECT embedding FROM '+table).fetchall()
 norms=[math.sqrt(sum(x*x for x in struct.unpack('<512f',r[0]))) for r in rows]
 out[table]={'count':len(rows),'norms':norms}
print(json.dumps(out))`],{encoding:'utf8'}));
assert.equal(vectors.media_embeddings.count,3);assert.equal(vectors.scene_embeddings.count,2);
for(const value of Object.values(vectors))assert(value.norms.every(n=>Math.abs(n-1)<.0001));
const tasks=await api('/api/tasks/completed');assert(tasks.some(t=>t.task_type==='run_processor_for_media'&&t.status==='completed'&&t.processed===3));
const browser=await chromium.launch({channel:'chrome',headless:true});
const context=await browser.newContext({locale:'en-US',viewport:{width:1440,height:1000}});
await context.route('**/api/**',r=>r.continue({headers:{...r.request().headers(),'x-omoide-contract-tasks':'skip'}}));
await context.route('**/*.tile.openstreetmap.org/**',r=>r.fulfill({contentType:'image/png',body:Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/l9sAAAAASUVORK5CYII=','base64')}));
const page=await context.newPage();page.setDefaultTimeout(20000);
const errors=[],consoleErrors=[],httpErrors=[],results=[],requests=[],inflight=new Set();
page.on('pageerror',e=>errors.push(e.message));
page.on('console',m=>{if(m.type()==='error')consoleErrors.push(m.text());});
page.on('request',r=>{requests.push({url:r.url(),method:r.method()});if(r.url().includes('/api/'))inflight.add(r);});
page.on('requestfinished',r=>inflight.delete(r));page.on('requestfailed',r=>inflight.delete(r));
page.on('response',r=>{if(r.status()>=400)httpErrors.push({url:r.url(),status:r.status()});});
async function settle(){const start=Date.now();while(inflight.size&&Date.now()-start<15000)await new Promise(r=>setTimeout(r,25));assert.equal(inflight.size,0,'API requests settled');}
async function check(name,fn){try{await fn();results.push({name,status:'passed'});console.log('PASS '+name);}catch(e){results.push({name,status:'failed',error:e.stack,url:page.url()});console.error('FAIL '+name+': '+e.message);await page.screenshot({path:path.join(output,'failure-'+results.length+'.png')});}}
const routes=['/','/images','/videos','/favorites','/searchresults?category=media&query=blue+ocean','/medium/1','/people','/person/1','/tags','/tag/1','/map','/geotagger','/orphanfaces','/highlights','/statistics','/albums','/album/1','/events','/event/1','/places','/places/media?city=Tokyo+%26+%E6%97%85%E8%A1%8C&country=Japan','/blur','/duplicates','/configuration','/missing','/nopersons','/untagged','/shortvideos','/lowresolution','/noexifdate','/broken'];
try {
 for(const route of routes)await check('page '+route,async()=>{
  await page.goto(base+route);await page.getByRole('heading',{level:1}).first().waitFor();await settle();
  assert.equal(await page.getByText('This page is being rebuilt',{exact:true}).count(),0);
  assert.equal(await page.getByRole('alert').count(),0,await page.getByRole('alert').allTextContents());
 });
 await check('real CLIP combined text search from indexed photos/video',async()=>{
  await page.goto(base+'/searchresults?category=media&query=blue+ocean+landscape');await page.locator('.search-results [data-media-id="1"]').waitFor();await settle();
  const response=await api('/api/search/combined?query=blue%20ocean%20landscape&limit=30');assert(response.media.some(m=>m.id===1));assert(response.media.every(m=>[1,2,3].includes(m.id)));
  await page.screenshot({path:path.join(output,'semantic-text.png')});
 });
 await check('real CLIP image upload returns self match and native multipart request',async()=>{
  const response=page.waitForResponse(r=>r.url().includes('/api/search/by-image')&&r.request().method()==='POST');
  await page.locator('input[type=file]').setInputFiles(fixture.upload);const r=await response;assert(r.ok());const body=await r.json();assert(body.some(m=>m.id===1));
  await page.locator('.search-results [data-media-id="1"]').waitFor();await settle();
  await page.screenshot({path:path.join(output,'semantic-image.png')});
 });
 await check('real CLIP scene text search opens bookmarked video and scene track',async()=>{
  await page.goto(base+'/searchresults?category=scene&query=colorful+test+pattern');await page.locator('[data-scene-id]').first().waitFor();await settle();
  const data=await api('/api/search/scenes?query=colorful%20test%20pattern&limit=30');assert.equal(data.items.length,2);assert(data.items.every(s=>s.media_id===2&&Number.isFinite(s.distance)));
  await page.screenshot({path:path.join(output,'semantic-scenes.png')});
  await page.locator('[data-scene-id]').first().getByRole('link').click();await page.getByRole('dialog',{name:'Media detail',exact:true}).waitFor();await page.locator('video.detail-video-element').waitFor();assert(new URL(page.url()).searchParams.has('t'));await settle();
 });
 await check('task panel is idle after actual ML work completed',async()=>{
  await page.goto(base+'/images');await page.getByRole('heading',{name:'Images',exact:true}).waitFor();await page.getByRole('button',{name:'Activity',exact:true}).click();await page.getByText('No active tasks.',{exact:true}).waitFor();assert(await page.getByRole('button',{name:'Process Unindexed Media',exact:true}).isEnabled());await settle();
 });
 await check('mobile light library, settings and statistics',async()=>{
  await page.setViewportSize({width:390,height:844});await page.evaluate(()=>localStorage.setItem('themeMode','light'));
  for(const route of ['/images','/configuration','/statistics']){await page.goto(base+route);await page.getByRole('heading',{level:1}).first().waitFor();await settle();assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));await page.screenshot({path:path.join(output,route.slice(1)+'-mobile-light.png')});}
 });
 assert.deepEqual(errors,[]);assert.deepEqual(httpErrors,[]);assert.deepEqual(consoleErrors,[]);
}finally{await writeFile(path.join(output,'report.json'),JSON.stringify({browser:browser.version(),results,errors,consoleErrors,httpErrors,vectors,mlTask,requests,notes:'31 release pages with actual Rust APIs. Three media and two scene vectors produced by actual CPU CLIP worker from synthetic PNG/video files. Real semantic text/image/scene search; only public map tiles stubbed. No personal media or source-model cache writes.'},null,2));await browser.close();}
console.log(`${results.filter(r=>r.status==='passed').length}/${results.length} whole-app groups passed`);if(errors.length||consoleErrors.length||httpErrors.length||results.some(r=>r.status!=='passed'))process.exitCode=1;
