import test from 'node:test';
import assert from 'node:assert/strict';

import {
  DRAFT_MODELS_TTL_MS,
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
