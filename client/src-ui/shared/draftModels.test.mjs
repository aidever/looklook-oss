import test from 'node:test';
import assert from 'node:assert/strict';

import {
  DRAFT_MODELS_TTL_MS,
  firstModelPreset,
  invalidateDraftModels,
  readCachedDraftModels,
  rememberCachedDraftModel,
  writeCachedDraftModels,
} from './draftModels.js';

function memStorage() {
  const map = new Map();
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
  };
}

test('caches non-empty model options per device/agent/profile and respects TTL', () => {
  const s = memStorage();
  const data = { installed: true, options: [{ value: 'sonnet', label: 'Sonnet' }], last: null };
  assert.equal(readCachedDraftModels('dev-1', 'claude', '', 1000, s), null);
  assert.equal(writeCachedDraftModels('dev-1', 'claude', '', { installed: true, options: [] }, 1000, s), false);
  assert.equal(writeCachedDraftModels('dev-1', 'claude', '', data, 1000, s), true);

  const hit = readCachedDraftModels('dev-1', 'claude', '', 1000 + DRAFT_MODELS_TTL_MS - 1, s);
  assert.equal(hit.fresh, true);
  assert.deepEqual(hit.data, data);

  // Different profile / device / agent are isolated
  assert.equal(readCachedDraftModels('dev-1', 'claude', 'p2', 2000, s), null);
  assert.equal(readCachedDraftModels('dev-2', 'claude', '', 2000, s), null);
  assert.equal(readCachedDraftModels('dev-1', 'codex', '', 2000, s), null);

  // Expired entry still returns data for instant render, but marks fresh=false
  const stale = readCachedDraftModels('dev-1', 'claude', '', 1000 + DRAFT_MODELS_TTL_MS + 1, s);
  assert.equal(stale.fresh, false);
  assert.deepEqual(stale.data, data);
});

test('rememberCachedDraftModel updates cached last model and effort in place', () => {
  const s = memStorage();
  const data = { installed: true, options: [{ value: 'opus', label: 'Opus' }], last: null };
  writeCachedDraftModels('dev-1', 'claude', 'p1', data, 1000, s);

  assert.equal(rememberCachedDraftModel('dev-1', 'claude', 'p1', 'opus', 'high', s), true);
  const after = readCachedDraftModels('dev-1', 'claude', 'p1', 2000, s);
  assert.equal(after.fresh, true);
  assert.deepEqual(after.data.last, { model: 'opus', effort: 'high' });

  // Resetting to default clears last
  assert.equal(rememberCachedDraftModel('dev-1', 'claude', 'p1', '', '', s), true);
  assert.equal(readCachedDraftModels('dev-1', 'claude', 'p1', 2000, s).data.last, null);
});

test('changing a model in chat expires default and named profile aliases only for this device and agent', () => {
  const s = memStorage();
  const data = { options: [{ value: 'old' }], last: { model: 'old' } };
  for (const profile of [null, 'official']) writeCachedDraftModels('a', 'codex', profile, data, 1, s);
  writeCachedDraftModels('a', 'claude', null, data, 1, s);
  writeCachedDraftModels('b', 'codex', null, data, 1, s);
  invalidateDraftModels('a', 'codex', s);
  for (const profile of [null, 'official']) assert.equal(readCachedDraftModels('a', 'codex', profile, 2, s), null);
  assert.ok(readCachedDraftModels('a', 'claude', null, 2, s).fresh);
  assert.ok(readCachedDraftModels('b', 'codex', null, 2, s).fresh);
});

test('a draft updates both aliases of the resolved account without changing another account', () => {
  const s = memStorage();
  for (const profile of [null, 'official', 'other']) {
    writeCachedDraftModels('a', 'codex', profile, { profile: profile ?? 'official', options: [{ value: 'm' }], last: null }, 1, s);
  }
  rememberCachedDraftModel('a', 'codex', 'official', 'm', 'high', s);
  assert.equal(readCachedDraftModels('a', 'codex', null, 2, s).data.last.model, 'm');
  assert.equal(readCachedDraftModels('a', 'codex', 'other', 2, s).data.last, null);
});

test('agy only forwards explicit choices, keeping cached values out of the first request', () => {
  assert.equal(firstModelPreset('agy', 'old', 'xhigh', false, false), null);
  assert.deepEqual(firstModelPreset('agy', 'new', 'xhigh', true, false), { agent: 'agy', model: 'new', effort: '' });
  assert.deepEqual(firstModelPreset('agy', 'old', 'low', false, true), { agent: 'agy', model: '', effort: 'low' });
  assert.deepEqual(firstModelPreset('codex', 'm', 'high', false, false), { agent: 'codex', model: 'm', effort: 'high' });
});

test('agy clears an explicitly saved effort when a restored draft changes models', async () => {
  const { draftModelChange } = await import('./draftModels.js');
  const old = { model: 'neon', effort: 'high' };
  const change = (agent, next) => JSON.parse(JSON.stringify({ ...old, ...draftModelChange(agent, old.model, next) }));
  assert.deepEqual(change('agy', 'gemini-pro-orchestrator'), { model: 'gemini-pro-orchestrator' });
  assert.deepEqual(change('agy', 'neon'), old);
  assert.deepEqual(change('claude', 'opus'), { model: 'opus', effort: 'high' });
});
