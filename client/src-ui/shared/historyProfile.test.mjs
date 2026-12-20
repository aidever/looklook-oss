import assert from 'node:assert/strict';
import test from 'node:test';
import { historyState, profileKey, profileLabel } from './historyProfile.js';

test('account filters are scoped to device, tool and provider', () => {
  const c = { agent: 'codex', profile_id: 'official', dev: 'a' };
  for (const patch of [{ agent: 'claude' }, { dev: 'b' }, { provider: 'custom' }, { profile_id: 'work' }]) {
    assert.notEqual(profileKey(c), profileKey({ ...c, ...patch }));
  }
  assert.equal(profileLabel({ ...c, profile_name: 'Work' }), 'Work');
  assert.equal(profileLabel({ ...c, provider: 'custom' }), 'custom');
  assert.equal(profileLabel(c, (key) => key), 'hist.local_profile');
});

test('stopped instance still has a resume target and appears in ended history', () => {
  assert.equal(historyState({ instance_id: 'i', running: false, live: false }), 'ended');
  assert.equal(historyState({ instance_id: 'i' }), 'open');
  assert.equal(historyState({ live: true }), 'live');
});
