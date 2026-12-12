// Q7: actual Rust API + Dioxus paging on a fresh, owned synthetic profile.
import assert from 'node:assert/strict';
import {spawn,execFileSync} from 'node:child_process';
import {once} from 'node:events';
import {mkdir,mkdtemp,writeFile} from 'node:fs/promises';
import {existsSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
const {chromium}=await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const root=fileURLToPath(new URL('../../../../../',import.meta.url));
await mkdir(path.join(root,'out/web-smoke'),{recursive:true});
const output=await mkdtemp(path.join(root,'out/web-smoke/timeline-'));
const venv=path.join(root,'.venv',process.platform==='win32'?'Scripts/python.exe':'bin/python');
const python=process.env.OMOIDE_TEST_PYTHON || (existsSync(venv)?venv:'python');
const fixture=mode=>execFileSync(python,[fileURLToPath(new URL('./timeline-fixture.py',import.meta.url)),mode],{env:{...process.env,OMOIDE_TIMELINE_TEST_ROOT:output}});
const executable=process.env.OMOIDE_TEST_SERVER || path.join(root,'rust/target/debug',process.platform==='win32'?'omoide-server.exe':'omoide-server');
const port=process.env.OMOIDE_TIMELINE_TEST_PORT || '8151';
const base=`http://127.0.0.1:${port}`;
fixture('prepare');
const env=Object.fromEntries(Object.entries(process.env).filter(([key])=>!key.toUpperCase().startsWith('OMOIDE_') && key!=='IS_DOCKER'));
env.APPDATA=path.join(output,'appdata');env.XDG_CONFIG_HOME=env.APPDATA;
const server=spawn(executable,['--port',port],{env,cwd:root,windowsHide:true,stdio:['ignore','pipe','pipe']});
let logs='',browser,page;
server.stdout.on('data',data=>logs+=data);server.stderr.on('data',data=>logs+=data);
const errors=[],reads=[],report={output};
const delay=ms=>new Promise(r=>setTimeout(r,ms));
try {
  let ready=false;
  for(let i=0;i<400;i++) {
    if(server.exitCode!==null)throw Error('Server failed: '+logs);
    const config=await fetch(base+'/api/config/').then(r=>r.json()).catch(()=>null);
    if(config) {
      assert.equal(path.resolve(config.general.data_dir).toLowerCase(),path.resolve(output,'appdata/omoide').toLowerCase());
      assert.deepEqual(config.general.media_dirs,[]);ready=true;break;
    }
    await delay(100);
  }
  assert(ready,'isolated server readiness');fixture('seed');
  const first=await fetch(base+'/api/person/1/timeline?limit=100').then(r=>r.json());
  assert.equal(first.items.length,100);assert.match(first.next_cursor,/^v1\|2026-01-03\|media\|31$/);
  const second=await fetch(base+'/api/person/1/timeline?limit=100&cursor='+encodeURIComponent(first.next_cursor)).then(r=>r.json());
  assert.equal(second.items.length,34);assert.equal(second.next_cursor,null);
  const all=[...first.items,...second.items];
  assert.equal(new Set(all.filter(i=>i.type==='media').map(i=>i.items.id)).size,130);
  assert.equal(all.filter(i=>i.type==='event').length,4);
  report.api='134 entries, 130 unique media, 4 events across two pages';
  browser=await chromium.launch({channel:'chrome',headless:true});
  page=await browser.newPage({viewport:{width:1440,height:1100},locale:'en-US'});
  await page.addInitScript(()=>localStorage.setItem('language','en'));
  page.on('pageerror',error=>errors.push(error.message));
  page.on('response',r=>{if(r.status()>=400)errors.push(`${r.status()} ${r.url()}`);});
  page.on('request',r=>{if(new URL(r.url()).pathname==='/api/person/1/timeline')reads.push(r.url());});
  await page.goto(base+'/person/1');
  await page.getByRole('tab',{name:'Timeline',exact:true}).click();
  await page.getByRole('button',{name:'View all 130 media',exact:true}).waitFor();
  await page.getByRole('heading',{name:'Yearly same-day',exact:true}).waitFor();
  assert.equal(await page.getByRole('heading',{name:'Yearly same-day',exact:true}).count(),1);
  await page.getByRole('heading',{name:'Yearly between photos',exact:true}).waitFor();
  assert(reads.some(url=>new URL(url).searchParams.get('cursor')===first.next_cursor));
  await page.getByRole('button',{name:'View all 130 media',exact:true}).click();
  const dialog=page.getByRole('dialog',{name:'2026-01-03',exact:true});
  await dialog.waitFor();
  assert.equal(await dialog.locator('[data-media-id]').count(),130);
  assert.equal(await dialog.locator('[data-media-id="1"]').count(),1);
  assert.equal(await dialog.locator('[data-media-id="130"]').count(),1);
  await page.screenshot({path:path.join(output,'same-day-gallery.png')});
  report.browser='130 media grouped across pages and visible in day gallery; recurring entries appear once';
  assert.deepEqual(errors,[]);report.status='passed';
  console.log('PASS Q7 timeline API, same-day continuation, yearly events and real day gallery: '+output);
} catch(error) {
  report.status='failed';report.error=error.stack;
  if(page){report.page=await page.locator('body').innerText();await page.screenshot({path:path.join(output,'failure.png')});}
  throw error;
} finally {
  await browser?.close();
  if(server.exitCode===null){const stopped=once(server,'exit');server.kill();await stopped;}
  await writeFile(path.join(output,'server.log'),logs);
  await writeFile(path.join(output,'report.json'),JSON.stringify({...report,errors,reads},null,2));
}
