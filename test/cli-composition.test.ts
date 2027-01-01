import assert from 'node:assert/strict';
import test from 'node:test';
import { cliDefaultLoaders, composeCliDeps } from '../src/cli-composition.js';
import { loadModule } from '../src/shared/lazy-import.js';

test('cliDefaultLoaders resolves every production lazy default without breaking overrides', async () => {
  for (const [name, load] of Object.entries(cliDefaultLoaders)) {
    const fn = await load();
    assert.equal(typeof fn, 'function', `${name} must resolve to a function`);
  }

  const interop = await loadModule<{ ok: number }>(
    'data:text/javascript,export default {__esModule:true,ok:1}',
    import.meta.url,
  );
  assert.equal(interop.ok, 1);

  const composed = composeCliDeps({
    env: {},
    dotEnvStatus: { loaded: false, path: '/unused/.env', count: 0 },
    fetchImpl: async () => new Response('{}'),
  });
  assert.equal(typeof composed.runValidationImpl, 'function');
  await assert.rejects(
    composed.runValidationImpl({ inputDir: '' }),
    /Missing required --input-dir value/u,
  );
});
