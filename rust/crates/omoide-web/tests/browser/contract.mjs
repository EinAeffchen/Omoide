import assert from 'node:assert/strict';

export async function contractSettings(base) {
  const response = await fetch(`${base}/api/config/`);
  assert(response.ok, `Could not read fixture settings (${response.status})`);
  assert.equal(response.headers.get('x-omoide-contract-mode'), 'true',
    'Start the fixture server with --contract before running this suite');
  return response.json();
}
