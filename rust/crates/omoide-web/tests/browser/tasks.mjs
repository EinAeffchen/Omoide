// Actual Chrome and isolated Rust API. Contract headers suppress heavyweight
// job execution; rich progress/failure scenarios are explicitly stubbed below.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdir,writeFile} from 'node:fs/promises';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
const {chromium}=await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const base=process.env.OMOIDE_WEB_TEST_URL || 'http://127.0.0.1:8136';
const root=fileURLToPath(new URL('../../../../../',import.meta.url));
const python=process.env.OMOIDE_TEST_PYTHON || path.join(root,'.venv',process.platform==='win32'?'Scripts/python.exe':'bin/python');
const fixture=(...args)=>execFileSync(python,[fileURLToPath(new URL('./task-fixture.py',import.meta.url)),...args],{encoding:'utf8'});
// Refuse task writes against any server outside this disposable profile.
const settingsResponse=await fetch(`${base}/api/config/`);
assert(settingsResponse.ok,'The isolated test server must expose its configuration');
const settings=await settingsResponse.json();
const normalized=value=>{const resolved=path.resolve(value);return process.platform==='win32'?resolved.toLowerCase():resolved;};
assert.equal(normalized(settings.general.data_dir),normalized(path.join(root,'out/web-smoke/p5-4/appdata/omoide')),'Refusing to test task writes against another profile');
assert.equal(settings.general.media_dirs.length,0,'The task fixture must have no configured media directories');
fixture('reset');
const output=path.resolve(process.env.OMOIDE_WEB_TEST_OUTPUT || path.join(root,'out/web-smoke/p5-4/browser'));
await mkdir(output,{recursive:true});
const browser=await chromium.launch({channel:'chrome',headless:process.env.HEADED!=='1'});
const context=await browser.newContext({viewport:{width:1440,height:1000}});
const page=await context.newPage();page.setDefaultTimeout(12000);
const errors=[],writes=[],reads=[],results=[];
page.on('pageerror',error=>errors.push(error.message));
page.on('request',request=>{if(request.url().includes('/api/tasks/'))(request.method()==='POST'?writes:reads).push({url:request.url(),time:Date.now()});});
await context.route('**/api/tasks/**',route=>route.continue({headers:{...route.request().headers(),'x-omoide-contract-tasks':'skip'}}));
const panel=()=>page.getByRole('dialog',{name:'Activity',exact:true});
const active=()=>panel().getByRole('region',{name:'Active tasks',exact:true});
const row=name=>panel().getByRole('article',{name,exact:true});
async function refresh(){await page.evaluate(()=>document.dispatchEvent(new Event('visibilitychange')));}
async function open(){if(!await panel().isVisible())await page.getByRole('button',{name:'Activity',exact:true}).click();await panel().getByText('Active Tasks',{exact:true}).waitFor();}
async function check(name,action){try{await action();results.push({name,status:'passed'});console.log(`PASS ${name}`);}catch(error){results.push({name,status:'failed',error:error.stack||String(error)});console.error(`FAIL ${name}: ${error.message}`);await page.screenshot({path:path.join(output,`failure-${results.length}.png`),fullPage:true});}}
const failures=[{path:'C:\\fixture\\旅行 <img src=x onerror="window.injected=true">.jpg',reason:'Unreadable test image & missing EXIF'},{path:'/fixture/b.png',reason:'Unsupported test file'}];
try{
  await check('header count, right drawer, baseline and determinate progress',async()=>{
    await page.goto(`${base}/images`);await page.getByLabel('Active tasks: 1',{exact:true}).waitFor();await open();
    assert.equal(await row('Find Duplicates').getByRole('progressbar').getAttribute('aria-valuenow'),'25');
    assert.equal(await panel().getByRole('button',{name:'Find Duplicates',exact:true}).isDisabled(),true);
    assert.equal(reads.some(r=>r.url.includes('baseline-scan/failures')),false);
    const bounds=await panel().boundingBox();assert(bounds.x>900 && bounds.x+bounds.width<=1441);
    await page.screenshot({path:path.join(output,'desktop-dark.png')});
  });
  await check('real job launch, repeated click guard, pending cancellation and server errors',async()=>{
    const start=panel().getByRole('button',{name:'Process Unindexed Media',exact:true});
    await start.click();await start.dispatchEvent('click');
    await row('Process Unindexed Media').waitFor();
    assert.equal(writes.filter(r=>new URL(r.url).pathname==='/api/tasks/process_media').length,1);
    assert.equal(await start.isDisabled(),true);
    await row('Process Unindexed Media').getByRole('button',{name:'Cancel',exact:true}).click();await row('Process Unindexed Media').waitFor({state:'hidden'});
    await panel().getByRole('button',{name:'Scan for New Files',exact:true}).click();
    await panel().getByRole('alert').filter({hasText:'No media directories configured.'}).waitFor();
    assert.equal(await panel().getByRole('button',{name:'Scan for New Files',exact:true}).isEnabled(),true);
  });
  await check('processor force options, mutual exclusion, cancellation',async()=>{
    await panel().getByRole('button',{name:'Individual Processors',exact:true}).click();
    await panel().getByRole('button',{name:'EXIF Data',exact:true}).click();await row('EXIF Data').waitFor();
    assert(writes.some(r=>r.url.includes('/run_processor/exif?force=false')));
    assert.equal(await panel().getByRole('button',{name:'Face Detection',exact:true}).isDisabled(),true);
    assert.equal(await panel().getByRole('switch',{name:'Force reprocess all files',exact:true}).isDisabled(),true);
    await row('EXIF Data').getByRole('button',{name:'Pause',exact:true}).click();
    await row('EXIF Data').getByRole('button',{name:'Resume',exact:true}).waitFor();
    assert.equal(await panel().getByRole('button',{name:'Face Detection',exact:true}).isEnabled(),true);
    await row('EXIF Data').getByRole('button',{name:'Resume',exact:true}).click();
    await row('EXIF Data').getByRole('button',{name:'Cancel',exact:true}).click();await row('EXIF Data').waitFor({state:'hidden'});
    await panel().getByRole('switch',{name:'Force reprocess all files',exact:true}).check();
    await panel().getByRole('button',{name:'EXIF Data',exact:true}).click();await row('EXIF Data (all files)').waitFor();
    assert(writes.some(r=>r.url.includes('/run_processor/exif?force=true')));
    await row('EXIF Data (all files)').getByRole('button',{name:'Cancel',exact:true}).click();await row('EXIF Data (all files)').waitFor({state:'hidden'});
    await row('Find Duplicates').getByRole('button',{name:'Cancel',exact:true}).click();await row('Find Duplicates').waitFor({state:'hidden'});
  });
  await check('merge progress, step labels, filenames, safe failure details and nested focus',async()=>{
    const rich={id:'rich-fixture',task_type:'cluster_persons',status:'running',total:100,processed:60,created_at:'2026-01-01T00:00:00Z',merge_total:20,merge_processed:5,merge_pending:3,current_step:'merging_similar_persons',current_item:'C:\\fixture\\旅行.jpg',failure_count:2};
    await page.route('**/api/tasks/active',route=>route.fulfill({json:[rich]}));
    await page.route('**/api/tasks/rich-fixture/failures',route=>route.fulfill({json:failures}));
    await refresh();await row('Cluster Persons').waitFor();
    assert.equal(await row('Cluster Persons').getByRole('progressbar',{name:'Cluster Persons: clustering',exact:true}).getAttribute('aria-valuenow'),'60');
    assert.equal(await row('Cluster Persons').getByRole('progressbar',{name:'Cluster Persons: merging',exact:true}).getAttribute('aria-valuenow'),'25');
    await row('Cluster Persons').getByText('Merging similar people — 旅行.jpg',{exact:true}).waitFor();
    await row('Cluster Persons').getByRole('button',{name:'View failures',exact:true}).click();
    const details=page.getByRole('dialog',{name:'Skipped Files (2)',exact:true});await details.waitFor();
    assert.equal(await details.getByText(failures[0].path,{exact:true}).isVisible(),true);
    assert.equal(await page.evaluate(()=>window.injected),undefined);
    await details.getByRole('button',{name:'Close',exact:true}).click();
    assert.equal(await panel().getByText(/^Last scan skipped/).count(),0,'Other task failures must not be labeled as scan failures');
    assert.equal(await row('Cluster Persons').getByRole('button',{name:'View failures',exact:true}).evaluate(el=>el===document.activeElement),true);
    await page.unroute('**/api/tasks/active');await refresh();await row('Cluster Persons').waitFor({state:'hidden'});
  });
  await check('fast scan completion notification, details and session deduplication',async()=>{
    let unavailable=true;
    await page.route('**/api/tasks/fast-scan/failures',route=>unavailable?route.fulfill({status:503,json:{detail:'Failure details temporarily unavailable'}}):route.fulfill({json:failures}));
    fixture('fast-scan');await refresh();
    await panel().getByRole('button',{name:'Retry scan details',exact:true}).waitFor();
    assert.notEqual(await page.evaluate(()=>sessionStorage.getItem('smol_lastSeenScanTaskId')),'fast-scan');
    unavailable=false;
    await panel().getByRole('button',{name:'Retry scan details',exact:true}).click();
    await panel().getByRole('alert').filter({hasText:'Scan skipped 2 files.'}).waitFor();
    await panel().getByRole('button',{name:'View scan failures',exact:true}).click();
    await page.getByRole('dialog',{name:'Skipped Files (2)',exact:true}).waitFor();
    await page.keyboard.press('Escape');assert.equal(await panel().isVisible(),true);
    assert.equal(await page.evaluate(()=>sessionStorage.getItem('smol_lastSeenScanTaskId')),'fast-scan');
    const before=reads.filter(r=>r.url.includes('fast-scan/failures')).length;
    await page.reload();await open();await panel().getByText('No active tasks.',{exact:true}).waitFor();
    assert.equal(reads.filter(r=>r.url.includes('fast-scan/failures')).length,before);
  });
  await check('polling failure backoff, recovery and hidden-window pause',async()=>{
    let fail=true;const attempts=[];
    await page.route('**/api/tasks/active',route=>{attempts.push(Date.now());return fail?route.fulfill({status:503,json:{detail:'Fixture temporarily unavailable'}}):route.continue();});
    await refresh();await panel().getByRole('alert').filter({hasText:'Task status unavailable: Fixture temporarily unavailable'}).waitFor();
    assert.equal(await panel().getByRole('button',{name:'Process Unindexed Media',exact:true}).isDisabled(),true);
    await page.waitForTimeout(4300);
    assert.equal(attempts.length,2);assert(attempts[1]-attempts[0]>=3900);
    fail=false;await panel().getByRole('button',{name:'Retry task status',exact:true}).click();
    await panel().getByRole('button',{name:'Process Unindexed Media',exact:true}).waitFor({state:'visible'});
    await page.waitForFunction(()=>!document.querySelector('.task-warning[role=alert]'));
    const before=attempts.length;
    await page.evaluate(()=>{Object.defineProperty(document,'hidden',{configurable:true,get:()=>true});document.dispatchEvent(new Event('visibilitychange'));});
    await page.waitForTimeout(2300);assert.equal(attempts.length,before);
    await page.evaluate(()=>{delete document.hidden;document.dispatchEvent(new Event('visibilitychange'));});
    await page.waitForTimeout(100);assert.equal(attempts.length,before+1);
    await page.unroute('**/api/tasks/active');
  });
  await check('presentation boundary and people feature flag',async()=>{
    for(const readonly of [true,false]){
      const ctx=await browser.newContext();const tab=await ctx.newPage();let taskRequests=0;let taskWrites=0;
      tab.on('pageerror',error=>errors.push(error.message));
      tab.on('request',r=>{if(r.url().includes('/api/tasks/')){taskRequests++;if(r.method()!=='GET')taskWrites++;}});
      await ctx.route(`${base}/images`,async route=>{
        const response=await route.fetch();let body=await response.text();
        body=body.replace(/("VITE_API_PRESENTATION_MODE"\s*:\s*)"[^"]*"/,`$1"${readonly}"`).replace(/("VITE_API_ENABLE_PEOPLE"\s*:\s*)"[^"]*"/,'$1"false"');
        await route.fulfill({response,body});
      });
      await tab.goto(`${base}/images`);await tab.getByRole('heading',{name:'Images',exact:true}).waitFor();
      if(readonly){assert.equal(await tab.getByRole('button',{name:'Activity',exact:true}).count(),0);await tab.waitForTimeout(250);assert(taskRequests>=2,'Library consumers still observe import completions in read-only mode');assert.equal(taskWrites,0);}
      else{await tab.getByRole('button',{name:'Activity',exact:true}).click();const drawer=tab.getByRole('dialog',{name:'Activity',exact:true});assert.equal(await drawer.getByRole('button',{name:'Cluster All Persons',exact:true}).count(),0);assert.equal(await drawer.getByRole('button',{name:'Backfill Face Timestamps',exact:true}).count(),0);}
      await ctx.close();
    }
  });
  await check('mobile layout, theme, Escape focus return and route persistence',async()=>{
    await panel().getByRole('button',{name:'Close dialog',exact:true}).click();
    await page.getByRole('button',{name:'Switch to light theme',exact:true}).click();
    await page.setViewportSize({width:390,height:844});await open();
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
    await page.screenshot({path:path.join(output,'mobile-light.png')});
    await page.keyboard.press('Escape');assert.equal(await page.getByRole('button',{name:'Activity',exact:true}).evaluate(el=>el===document.activeElement),true);
    await page.setViewportSize({width:1440,height:1000});
    for(let i=0;i<3;i++){await page.getByRole('link',{name:'UI components',exact:true}).click();await page.getByRole('heading',{name:'UI components',exact:true}).waitFor();await page.getByRole('link',{name:'Images',exact:true}).first().click();}
    await open();assert.equal(await panel().count(),1);
    await page.screenshot({path:path.join(output,'desktop-light.png')});
  });
  assert.deepEqual(errors,[],'Uncaught Chrome errors');
}finally{await writeFile(path.join(output,'report.json'),JSON.stringify({browser:await browser.version(),results,errors,writes,reads,notes:'Launch/cancel/poll/error APIs use isolated Rust server; rich merge/failure bodies are test stubs. Contract header suppresses heavyweight execution.'},null,2));await browser.close();}
console.log(`${results.filter(r=>r.status==='passed').length}/${results.length} task groups passed`);
if(results.some(r=>r.status!=='passed') || errors.length)process.exitCode=1;
