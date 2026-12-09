// Installed Chrome, disposable profile and real Rust HTTP APIs. Seed the empty
// isolated profile with seed-interop.py; API response bodies are never mocked.
import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE || "playwright");
const base = process.env.OMOIDE_WEB_TEST_URL || "http://127.0.0.1:8136";
const output = path.resolve(process.env.OMOIDE_WEB_TEST_OUTPUT || "../../../../../out/web-smoke/p5-3/browser");
await mkdir(output, { recursive:true });
const browser = await chromium.launch({channel:"chrome",headless:process.env.HEADED !== "1"});
const context = await browser.newContext({viewport:{width:1440,height:1100},reducedMotion:"reduce"});
// Avoid a dependency on a public map service in acceptance tests. Production
// retains OpenStreetMap attribution/tiles; markers and bounds are real Leaflet.
async function offlineTiles(ctx) {
  await ctx.route("https://*.tile.openstreetmap.org/**",route => route.fulfill({contentType:"image/svg+xml",body:'<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256"><rect width="256" height="256" fill="#cdd7da"/><path d="M0 128H256M128 0V256" stroke="#b6c3c6"/></svg>'}));
}
await offlineTiles(context);
const page = await context.newPage();
page.setDefaultTimeout(15000);
const errors = [];
const responses = [];
page.on("pageerror",error => errors.push(error.message));
page.on("response",response => { if(response.url().includes("/api/")) responses.push({url:response.url(),status:response.status()}); });
const results = [];
async function check(name, action) {
  try { await action(); results.push({name,status:"passed"}); console.log(`PASS ${name}`); }
  catch(error) { results.push({name,status:"failed",error:error.stack || String(error)}); console.error(`FAIL ${name}: ${error.message}`); await page.screenshot({path:path.join(output,`failure-${results.length}.png`),fullPage:true}); }
}
const map = () => page.getByRole("region",{name:"Media locations",exact:true});
const graph = () => page.getByRole("region",{name:"Person relationships",exact:true});
async function ready(locator) { await locator.locator(':scope[data-state="ready"]').waitFor(); }
async function attr(locator,name,value) {
  await page.waitForFunction(({label,name,value}) => document.querySelector(`[role="region"][aria-label="${label}"]`)?.getAttribute(name) === value,
    {label:await locator.getAttribute("aria-label"),name,value});
}
async function demo() { await page.goto(`${base}/_interop`); await ready(map()); await ready(graph()); }
try {
  await check("lazy same-origin libraries, real map and graph API data",async () => {
    await page.goto(`${base}/_ui`);
    await page.getByRole("heading",{name:"UI components",exact:true}).waitFor();
    assert.equal(await page.evaluate(() => Boolean(window.L || window.G6)),false);
    await page.getByRole("link",{name:"Map and graph",exact:true}).click();
    await ready(map()); await ready(graph());
    await attr(map(),"data-location-count","3");
    await attr(map(),"data-marker-count","2");
    await attr(graph(),"data-node-count","3");
    await attr(graph(),"data-edge-count","3");
    assert.equal(await page.locator("canvas").count(),4); // G6's four rendering layers.
    assert.equal(await page.evaluate(() => window.L.version),"1.9.4");
    assert(responses.some(r => r.url.includes("/api/media/locations") && r.status === 200));
    assert(responses.some(r => r.url.includes("/api/person/1/relationships") && r.status === 200));
    assert.equal(await page.evaluate(() => window.injected),undefined);
    assert.equal(await page.locator('img[src="x"]').count(),0);
    await page.evaluate(()=>window.scrollTo(0,0));
    await page.screenshot({path:path.join(output,"desktop-dark.png"),fullPage:true});
  });
  await check("Leaflet clustering, viewport requests, thumbnail popup and Rust callback",async () => {
    await map().locator('.omoide-map-cluster').click();
    await attr(map(),"data-marker-count","2");
    await page.getByText(/^Zoom: 18/).waitFor();
    await map().locator('.omoide-map-marker').first().click();
    const popup = map().locator('.leaflet-popup-content');
    await popup.waitFor();
    assert.equal(await popup.locator('img').evaluate(img => img.complete && img.naturalWidth>0),true);
    await popup.getByRole("button",{name:/View media/}).click();
    await page.getByText(/^Media selected: [12]$/).waitFor();
    assert(responses.some(r => r.url.includes("north=") && r.url.includes("west=")));
    await page.getByRole("switch",{name:"Show map tiles"}).uncheck();
    assert.equal(await map().locator('.leaflet-tile').count(),0);
  });
  await check("map click and draggable editor marker cross into Rust",async () => {
    await page.getByRole("switch",{name:"Preview location editing"}).check();
    await map().click({position:{x:100,y:180}});
    await page.getByText(/^Selected location:/).waitFor();
    const before = await page.getByText(/^Selected location:/).textContent();
    const marker = map().locator('.omoide-map-selection');
    const bounds = await marker.boundingBox();
    await page.mouse.move(bounds.x+20,bounds.y+20);
    await page.mouse.down(); await page.mouse.move(bounds.x+90,bounds.y+50,{steps:8}); await page.mouse.up();
    await page.waitForFunction(text => [...document.querySelectorAll('.interop-readout')].some(el => el.textContent.startsWith('Selected location:') && el.textContent !== text),before);
    await page.getByRole("switch",{name:"Preview location editing"}).uncheck();
    assert.equal(await marker.evaluate(el => el.classList.contains('leaflet-marker-draggable')),false);
  });
  await check("G6 canvas node click, weighted edge filtering and empty data",async () => {
    await graph().scrollIntoViewIfNeeded();
    const bounds = await graph().boundingBox();
    // The root is at the center between the two fixture neighbors.
    await graph().click({position:{x:bounds.width/2,y:bounds.height/2}});
    await page.getByText("Person selected: 1",{exact:true}).waitFor();
    await page.getByRole("switch",{name:"Show edge weights"}).check();
    await page.getByRole("slider",{name:/Minimum shared photos/}).press("ArrowRight");
    await attr(graph(),"data-edge-count","2");
    await page.getByRole("slider",{name:/Minimum shared photos/}).press("End");
    await attr(graph(),"data-edge-count","0");
    await page.getByRole("slider",{name:/Minimum shared photos/}).press("Home");
    await attr(graph(),"data-edge-count","3");
    await page.getByLabel("Generations",{exact:true}).selectOption("1");
    await page.getByLabel("Person ID",{exact:true}).fill("99999");
    await page.getByRole("alert").filter({hasText:"Person not found"}).waitFor();
    await attr(graph(),"data-node-count","0");
    await page.getByLabel("Person ID",{exact:true}).fill("1");
    await attr(graph(),"data-node-count","3");
    await page.getByRole("button",{name:"Reset graph view"}).click();
  });
  await check("theme, responsive resize and canvas redraw",async () => {
    await page.getByRole("button",{name:"Switch to light theme"}).click();
    await ready(graph());
    await page.evaluate(()=>window.scrollTo(0,0));
    await page.screenshot({path:path.join(output,"desktop-light.png"),fullPage:true});
    await page.setViewportSize({width:390,height:844});
    await graph().scrollIntoViewIfNeeded();
    await page.waitForFunction(() => {
      const host=document.querySelector('[aria-label="Person relationships"]');
      return host?.querySelector('canvas')?.getBoundingClientRect().width === host?.clientWidth;
    });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),true);
    await page.evaluate(()=>window.scrollTo(0,0));
    await page.screenshot({path:path.join(output,"mobile-light.png"),fullPage:true});
    await page.setViewportSize({width:1440,height:1100});
  });
  await check("unmount/remount, same-document routing and listener cleanup",async () => {
    await page.getByRole("switch",{name:"Mount renderers"}).uncheck();
    assert.equal(await page.locator(".interop-host, canvas, .leaflet-container").count(),0);
    await page.getByRole("switch",{name:"Mount renderers"}).check();
    await ready(map()); await ready(graph());
    assert.equal(await page.locator("canvas").count(),4);
    for(let i=0;i<3;i++) {
      await page.getByRole("link",{name:"UI components",exact:true}).click();
      assert.equal(await page.locator("canvas, .leaflet-container").count(),0);
      await page.getByRole("link",{name:"Map and graph",exact:true}).click();
      await ready(map()); await ready(graph());
    }
    assert.equal(await page.locator("canvas").count(),4);
    assert.equal(await page.locator('script[src*="leaflet.js"]').count(),1);
    assert.equal(await page.locator('script[src*="g6.min"]').count(),1);
  });
  await check("library-load failure and retry",async () => {
    const retryContext = await browser.newContext(); await offlineTiles(retryContext);
    const retryPage = await retryContext.newPage();
    retryPage.on("pageerror",error=>errors.push(error.message));
    let blocked = false;
    let graphBlocked = false;
    await retryContext.route("**/leaflet.js",route => {
      if(!blocked) {blocked=true; return route.abort("failed");}
      return route.continue();
    });
    await retryContext.route("**/g6.min*.js",route => {
      if(!graphBlocked) {graphBlocked=true; return route.abort("failed");}
      return route.continue();
    });
    await retryPage.goto(`${base}/_interop`);
    await retryPage.locator('.interop-frame').filter({has:retryPage.getByRole('region',{name:'Media locations',exact:true})}).getByRole("button",{name:"Retry renderer"}).click();
    await retryPage.locator('[aria-label="Media locations"][data-state="ready"]').waitFor();
    await retryPage.locator('.interop-frame').filter({has:retryPage.getByRole('region',{name:'Person relationships',exact:true})}).getByRole("button",{name:"Retry renderer"}).click();
    await retryPage.locator('[aria-label="Person relationships"][data-state="ready"]').waitFor();
    await retryContext.close();
  });
  await check("late script load after unmount and node cap",async () => {
    const lateContext = await browser.newContext(); await offlineTiles(lateContext);
    const late = await lateContext.newPage(); late.on("pageerror",error=>errors.push(error.message));
    let release;
    const held = new Promise(resolve=>{release=resolve;});
    await lateContext.route("**/leaflet.js",async route=>{await held; await route.continue();});
    await lateContext.route(`${base}/_interop`,async route=>{
      const response=await route.fetch();
      const html=(await response.text()).replace(/("PERSON_RELATIONSHIP_MAX_NODES"\s*:\s*")[^"]+"/,'$12"');
      await route.fulfill({response,body:html});
    });
    await late.goto(`${base}/_interop`);
    await late.getByRole("switch",{name:"Mount renderers"}).uncheck();
    release();
    await late.getByRole("switch",{name:"Mount renderers"}).check();
    await late.locator('[aria-label="Media locations"][data-state="ready"]').waitFor();
    await late.locator('[aria-label="Person relationships"][data-node-count="2"]').waitFor();
    assert.equal(await late.locator("canvas").count(),4);
    await lateContext.close();
  });
  assert.deepEqual(errors,[],"Uncaught browser errors");
} finally {
  await writeFile(path.join(output,"report.json"),JSON.stringify({browser:await browser.version(),tileService:"local tile stub; API data from Rust backend",results,uncaught:errors,apiResponses:responses},null,2));
  await browser.close();
}
const failures=results.filter(r=>r.status!=="passed");
console.log(`${results.length-failures.length}/${results.length} Chrome interop groups passed`);
if(failures.length || errors.length) process.exitCode=1;
