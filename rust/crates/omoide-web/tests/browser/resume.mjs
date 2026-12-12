// Owns a fresh synthetic profile and server; exercises actual blur, file-boundary
// pause, process restart, durable progress and explicit resume through the UI.
import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const root = fileURLToPath(new URL('../../../../../', import.meta.url));
const output = path.join(root, 'out/web-smoke/resume');
const python = process.env.OMOIDE_TEST_PYTHON || path.join(root, '.venv', process.platform === 'win32' ? 'Scripts/python.exe' : 'bin/python');
const executable = process.env.OMOIDE_TEST_SERVER || path.join(root, 'rust/target/debug', process.platform === 'win32' ? 'omoide-server.exe' : 'omoide-server');
const fixture = (...args) => execFileSync(python, [fileURLToPath(new URL('./resume-fixture.py', import.meta.url)), ...args], { encoding: 'utf8' });
const port = process.env.OMOIDE_RESUME_TEST_PORT || '8149';
const base = `http://127.0.0.1:${port}`;
fixture('prepare'); // Refuses to overwrite an existing test profile.
await mkdir(path.join(output, 'browser'), { recursive: true });
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('OMOIDE_') && key !== 'IS_DOCKER'));
env.APPDATA = path.join(output, 'appdata');
env.XDG_CONFIG_HOME = env.APPDATA;
let server;
let logs = '';
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
async function waitFor(read, test, timeout = 60000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const result = await read().catch(() => null);
    if (result && test(result)) return result;
    if (server?.exitCode !== null) throw Error(`Server exited: ${logs.slice(-2000)}`);
    await delay(100);
  }
  throw Error('Timed out waiting for saved processor progress');
}
async function start() {
  server = spawn(executable, ['--port', port, '--contract'], { env, cwd: root, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
  server.stdout.on('data', data => { logs += data; });
  server.stderr.on('data', data => { logs += data; });
  await waitFor(() => fetch(`${base}/api/config/`).then(r => r.json()), data => {
    const normalize = value => path.resolve(value).replaceAll('\\', '/').toLowerCase();
    return normalize(data.general.data_dir) === normalize(path.join(output, 'appdata/omoide'));
  });
}
async function stop() {
  if (server && server.exitCode === null) { const exited = once(server, 'exit'); server.kill(); await exited; }
}
const errors = [];
let browser;
const report = {};
try {
  await start(); fixture('seed');
  const created = await (await fetch(`${base}/api/tasks/run_processor/blur?force=true`, {
    method: 'POST', headers: { 'X-Omoide-Contract-Tasks': 'skip' },
  })).json();
  assert.ok(created.id);
  const task = () => fetch(`${base}/api/tasks/${created.id}`).then(r => r.json());
  browser = await chromium.launch({ channel: 'chrome', headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 1000 } });
  page.on('pageerror', error => errors.push(error.message));
  page.on('response', r => { if (r.status() >= 400) errors.push(`${r.status()} ${r.url()}`); });
  const open = async () => { await page.getByRole('button', { name: 'Activity', exact: true }).click(); };
  const row = () => page.getByRole('article', { name: 'Blur Score (all files)', exact: true });
  await page.goto(`${base}/images`);
  await page.locator('.media-card').first().waitFor();
  assert.equal(await page.getByText(/Invalid API response/).count(), 0);
  await open();
  await row().getByRole('button', { name: 'Pause', exact: true }).click();
  await row().getByRole('button', { name: 'Resume', exact: true }).waitFor();
  await page.reload(); await open();
  await row().getByRole('button', { name: 'Resume', exact: true }).click();
  await waitFor(task, t => t.status === 'running' && t.processed >= 2 && t.processed < t.total);
  await row().getByRole('button', { name: 'Pause', exact: true }).click();
  const paused = await waitFor(task, t => t.status === 'paused');
  assert.ok(paused.processed >= 2 && paused.processed < 130);
  assert.equal(paused.total, 130);
  fixture('mark-completed', String(paused.processed));
  await row().getByText('Progress saved. Resume to continue the remaining files.', { exact: true }).waitFor();
  await page.screenshot({ path: path.join(output, 'browser/paused.png') });
  await stop(); await start();
  const recovered = await task();
  assert.equal(recovered.status, 'paused');
  assert.equal(recovered.processed, paused.processed);
  await page.reload(); await open();
  await row().getByRole('button', { name: 'Resume', exact: true }).click();
  const done = await waitFor(task, t => t.status === 'completed', 120000);
  assert.equal(done.processed, 130); assert.equal(done.total, 130);
  fixture('verify', String(paused.processed));
  assert.deepEqual(errors, []);
  Object.assign(report, { status: 'passed', pausedAt: paused.processed, total: 130, restart: true, completedFilesUntouched: true, errors });
  console.log(JSON.stringify(report));
} finally {
  await browser?.close(); await stop();
  await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2));
  await writeFile(path.join(output, 'server.log'), logs);
}
