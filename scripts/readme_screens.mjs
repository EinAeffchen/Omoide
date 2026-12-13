// Capture the real current app with downloaded CC0 media in an isolated profile.
// Prepare first: python scripts/readme_demo.py
// Dependencies: npm ci in rust/crates/omoide-web/tests/browser; a current server
// and web build; FFmpeg in PATH; OMOIDE_DEMO_RUNTIME for dynamic ONNX builds.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createRequire} from 'node:module';
import {access, cp, mkdir, writeFile} from 'node:fs/promises';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const root=fileURLToPath(new URL('../',import.meta.url));
const demo=path.join(root,'out/readme-demo');
const output=path.join(root,'docs/screenshots');
const require=createRequire(path.join(root,'rust/crates/omoide-web/tests/browser/package.json'));
const {chromium}=require('playwright');
const base='http://127.0.0.1:8157';
const env=Object.fromEntries(Object.entries(process.env).filter(([key])=>!key.toUpperCase().startsWith('OMOIDE_') && key!=='IS_DOCKER'));
env.APPDATA=path.join(demo,'appdata');env.XDG_CONFIG_HOME=env.APPDATA;
const modelCache = process.env.OMOIDE_DEMO_CLIP_CACHE;
const searchQuery = 'snowy mountains above a flower meadow';
if (modelCache) {
  const model = 'XLM-Roberta-Base-ViT-B-32__laion5b_s13b_b90k';
  const source = path.join(modelCache, model);
  for (const file of ['.complete', 'visual/model.onnx', 'textual/model.onnx', 'textual/tokenizer.json']) {
    await access(path.join(source, file));
  }
  const destination = path.join(env.APPDATA, 'omoide/models/clip', model);
  await cp(source, destination, {recursive: true, force: false});
  env.OMOIDE_AI__CLIP_MODEL = 'xlm-roberta-base-ViT-B-32';
  env.OMOIDE_PROCESSORS__IMAGE_EMBEDDING_PROCESSOR_ACTIVE = 'true';
  env.OMOIDE_PROCESSORS__PREFER_GPU = 'false';
}
if(process.env.OMOIDE_DEMO_RUNTIME){env.PATH=process.env.OMOIDE_DEMO_RUNTIME+path.delimiter+env.PATH;env.ORT_DYLIB_PATH=path.join(process.env.OMOIDE_DEMO_RUNTIME,process.platform==='win32'?'onnxruntime.dll':'libonnxruntime.so');}
const server=spawn(process.env.OMOIDE_DEMO_SERVER||path.join(root,'rust/target/debug',process.platform==='win32'?'omoide-server.exe':'omoide-server'),['--port','8157'],{cwd:root,env,windowsHide:true,stdio:['ignore','pipe','pipe']});
let log='',browser;
server.stdout.on('data',b=>log+=b);server.stderr.on('data',b=>log+=b);
const delay=ms=>new Promise(r=>setTimeout(r,ms));
async function api(route,body,method=body===undefined?'GET':'POST'){
  const response=await fetch(base+route,{method,headers:{'Content-Type':'application/json'},body:body===undefined?undefined:JSON.stringify(body)});
  if(!response.ok)throw Error(`${response.status} ${route}: ${await response.text()}`);
  return response.status===204?null:response.json();
}
async function task(name){
  const started=await api('/api/tasks/'+name,{});
  for(let i=0;i<600;i++){
    const current=await api('/api/tasks/'+started.id);
    if(current.status==='completed')return;
    assert(!['failed','cancelled'].includes(current.status),JSON.stringify(current));
    await delay(500);
  }
  throw Error('Task timed out: '+name);
}
const errors=[],checks=[],expectedResponses=[];
try{
  let ready=false;
  for(let i=0;i<150;i++){
    assert(server.exitCode===null,'Demo server exited: '+log);
    const config=await api('/api/config/').catch(()=>null);
    if(config){assert.equal(path.resolve(config.general.data_dir).toLowerCase(),path.join(demo,'profile').toLowerCase());ready=true;break;}
    await delay(200);
  }
  assert(ready,'Demo server readiness: '+log);
  await task('scan');
  await task('process_media');
  const pageData=await api('/api/media/?limit=100');
  const media=pageData.items||pageData;
  assert.equal(media.length,16,`Expected all downloaded media, found ${media.length}`);
  assert(media.every(m=>m.thumbnail_path),'Every media needs a real preview');
  const images=media.filter(m=>!m.filename.endsWith('.webm'));
  const videos=media.filter(m=>m.filename.endsWith('.webm'));
  assert.equal(videos.length,3);
  let albums=await api('/api/albums');albums=albums.items||albums;
  const groups=[['Mountain escapes',images.filter(m=>/mountain|landscape-nature/i.test(m.filename))],['By the water',images.filter(m=>/beach|coast|lake|cliff/i.test(m.filename))],['Moving water',videos]];
  for(const [name,items] of groups){
    const album=albums.find(a=>a.name===name)||await api('/api/albums',{name,description:'Curated CC0 media for the README Demo profile.'});
    await api(`/api/albums/${album.id}/media`,{media_ids:items.map(m=>m.id)});
  }
  for(const [name,items] of [['mountains',groups[0][1]],['water',groups[1][1]],['coast',images.filter(m=>/beach|coast|cliff/i.test(m.filename))],['outdoors',media]]){
    const tag=await api('/api/tags/',{name});
    for(const item of items)await api(`/api/tags/media/${item.id}/${tag.id}`,{});
  }
  for(const item of images.slice(0,5))await api(`/api/media/${item.id}/favorite`,{is_favorite:true},'PATCH');
  await mkdir(output,{recursive:true});
  browser=await chromium.launch({channel:'chrome',headless:true});
  const context=await browser.newContext({viewport:{width:1600,height:1000},locale:'en-US'});
  await context.addInitScript(()=>{localStorage.setItem('themeMode','dark');localStorage.setItem('language','en');localStorage.setItem('gridDensity','comfortable');localStorage.setItem('viewerInfoOpen','true');});
  const page=await context.newPage();
  page.on('pageerror',e=>errors.push(e.message));
  page.on('response',r=>{
    // The default Similar tab reports absent embeddings with a documented 404.
    if(r.status()===404 && /\/api\/media\/\d+\/get-similar$/.test(new URL(r.url()).pathname))expectedResponses.push(`${r.status()} ${r.url()}`);
    else if(r.status()>=400)errors.push(`${r.status()} ${r.url()}`);
  });
  async function capture(name,route,action){
    await page.goto(base+route,{waitUntil:'networkidle'});
    if(route.startsWith('/medium/'))await page.getByRole('toolbar',{name:'Media viewer'}).waitFor();
    else await page.locator('h1').first().waitFor();
    if(action)await action();
    await page.waitForFunction(()=>[...document.images].every(i=>i.complete));
    await delay(700);
    const state=await page.evaluate(()=>({overflow:document.documentElement.scrollWidth>innerWidth,broken:[...document.images].filter(i=>i.naturalWidth===0).map(i=>i.src),title:document.title}));
    assert(!state.overflow,`${name}: horizontal overflow`);assert.deepEqual(state.broken,[],`${name}: broken previews`);
    await page.screenshot({path:path.join(output,name+'.png')});
    checks.push({name,route,...state});console.log('Captured '+name);
  }
  await capture('library-grid','/images');
  const landscape=images.find(m=>m.filename==='Mountains 736886.jpg');
  await capture('media-detail','/medium/'+landscape.id,()=>page.getByRole('tab',{name:'Tags',exact:true}).click());
  await capture('videos','/videos');
  await capture('albums','/albums');
  await capture('tags','/tags');
  await capture('settings-profiles','/configuration',()=>page.getByRole('tab',{name:'Profiles',exact:true}).click());
  await capture('home','/');
  if (modelCache) {
    const query = new URLSearchParams({category: 'media', query: searchQuery});
    const results = await api('/api/search/combined?' + query);
    assert(results.media.some(item => item.id === landscape.id), 'Semantic search must find the demo mountain photo');
    await capture('search-semantic', '/searchresults?' + query, async () => {
      await page.getByRole('heading', {name: `Search Results for "${searchQuery}"`}).waitFor();
      await page.locator(`.search-results [data-media-id="${landscape.id}"]`).waitFor();
    });
  }
  assert.deepEqual(errors,[]);
  await writeFile(path.join(demo,'capture-report.json'),JSON.stringify({media:media.length,images:images.length,videos:videos.length,checks,errors,expectedResponses},null,2));
  console.log(`PASS: real scans, processing, previews and ${checks.length} screenshots`);
}finally{
  await browser?.close();server.kill();
  await writeFile(path.join(demo,'server.log'),log);
}
