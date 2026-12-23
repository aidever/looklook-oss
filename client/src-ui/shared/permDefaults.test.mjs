import assert from 'node:assert/strict';
import test from 'node:test';

import { defaultFullAccess, evaluateDefaultPermOffer, isNewSessionForPermOffer, modeToDefaultFullAccess } from './permDefaults.js';

test('defaultFullAccess reads settings with true fallback', () => {
  assert.equal(defaultFullAccess(null), true);
  assert.equal(defaultFullAccess({}), true);
  assert.equal(defaultFullAccess({ default_full_access: true }), true);
  assert.equal(defaultFullAccess({ default_full_access: false }), false);
});

test('modeToDefaultFullAccess maps persistent modes and ignores temporary ones', () => {
  assert.equal(modeToDefaultFullAccess('codex', 'fullAccess'), true);
  assert.equal(modeToDefaultFullAccess('codex', 'fullGuarded'), true);
  assert.equal(modeToDefaultFullAccess('codex', 'workspaceWrite'), false);
  assert.equal(modeToDefaultFullAccess('codex', 'askCommands'), false);
  assert.equal(modeToDefaultFullAccess('codex', 'readOnly'), null);

  for (const agent of ['claude', 'agy']) {
    assert.equal(modeToDefaultFullAccess(agent, 'bypassPermissions'), true);
    assert.equal(modeToDefaultFullAccess(agent, 'default'), false);
    assert.equal(modeToDefaultFullAccess(agent, 'plan'), null);
    assert.equal(modeToDefaultFullAccess(agent, 'acceptEdits'), null);
    assert.equal(modeToDefaultFullAccess(agent, 'auto'), null);
  }
  assert.equal(modeToDefaultFullAccess('shell', 'default'), null);
});

test('isNewSessionForPermOffer accepts empty sessions and recent single-turn sessions', () => {
  const now = 1_700_000_000_000;
  assert.equal(isNewSessionForPermOffer({ items: [], createdAt: now - 3600_000, now }), true);
  assert.equal(isNewSessionForPermOffer({ items: [{ k: 'user' }], createdAt: now - 60_000, now }), true);
  assert.equal(isNewSessionForPermOffer({ items: [{ k: 'user' }], createdAt: new Date(now - 60_000).toISOString(), now }), true);
  assert.equal(isNewSessionForPermOffer({ items: [{ k: 'user' }], createdAt: now - 3600_000, now }), false);
  assert.equal(isNewSessionForPermOffer({ items: [{ k: 'user' }], createdAt: null, now }), false);
  assert.equal(isNewSessionForPermOffer({ items: [{ k: 'user' }, { k: 'user' }], createdAt: now - 10_000, now }), false);
});

test('evaluateDefaultPermOffer checks diff, role, dismissal and session age', () => {
  const now = 1_700_000_000_000;
  assert.deepEqual(
    evaluateDefaultPermOffer({ agent: 'codex', mode: 'workspaceWrite', currentDefault: true, items: [], createdAt: now, isAdmin: true, dismissed: false, now }),
    { target: false, mode: 'workspaceWrite' },
  );
  assert.deepEqual(
    evaluateDefaultPermOffer({ agent: 'claude', mode: 'bypassPermissions', currentDefault: false, items: [], createdAt: now, isAdmin: true, dismissed: false, now }),
    { target: true, mode: 'bypassPermissions' },
  );
  assert.equal(
    evaluateDefaultPermOffer({ agent: 'codex', mode: 'fullAccess', currentDefault: true, items: [], createdAt: now, isAdmin: true, dismissed: false, now }),
    null,
  );
  assert.equal(
    evaluateDefaultPermOffer({ agent: 'codex', mode: 'readOnly', currentDefault: true, items: [], createdAt: now, isAdmin: true, dismissed: false, now }),
    null,
  );
  assert.equal(
    evaluateDefaultPermOffer({ agent: 'codex', mode: 'workspaceWrite', currentDefault: true, items: [], createdAt: now, isAdmin: false, dismissed: false, now }),
    null,
  );
  assert.equal(
    evaluateDefaultPermOffer({ agent: 'codex', mode: 'workspaceWrite', currentDefault: true, items: [], createdAt: now, isAdmin: true, dismissed: true, now }),
    null,
  );
  assert.equal(
    evaluateDefaultPermOffer({ agent: 'agy', mode: 'default', currentDefault: true, items: [{ k: 'user' }, { k: 'user' }], createdAt: now, isAdmin: true, dismissed: false, now }),
    null,
  );
});
