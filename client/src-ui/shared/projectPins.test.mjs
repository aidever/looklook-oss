import test from 'node:test';
import assert from 'node:assert/strict';

import {
  isLocalPinned,
  localPinKey,
  readLocalPins,
  setLocalPin,
  useLocalProjectPin,
  writeLocalPins,
} from './projectPins.js';

function memStorage() {
  const map = new Map();
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
  };
}

test('useLocalProjectPin enforces local-only pins when logged out or on shared computers', () => {
  const devices = {
    byId: (id) => ({ own: { id: 'own', shared: false }, sh1: { id: 'sh1', shared: true } }[id] ?? null),
  };
  // Not logged in: local computer and shared computer both use local pins
  assert.equal(useLocalProjectPin({ loggedIn: false, device: null, devices }), true);
  assert.equal(useLocalProjectPin({ loggedIn: false, device: 'own', devices }), true);
  assert.equal(useLocalProjectPin({ loggedIn: false, device: 'sh1', devices }), true);

  // Logged in: own computer syncs via /projects, shared computer still uses local pins
  assert.equal(useLocalProjectPin({ loggedIn: true, device: null, devices }), false);
  assert.equal(useLocalProjectPin({ loggedIn: true, device: 'own', devices }), false);
  assert.equal(useLocalProjectPin({ loggedIn: true, device: 'sh1', devices }), true);
});

test('localPinKey keeps local computer consistent across single/multi mode and isolates shared devices', () => {
  assert.equal(localPinKey(null, '/work/app/', 'self-1'), localPinKey('self-1', '/work/app', 'self-1'));
  assert.notEqual(localPinKey('sh-1', '/work/app', 'self-1'), localPinKey('sh-2', '/work/app', 'self-1'));
  assert.notEqual(localPinKey('sh-1', '/work/app', 'self-1'), localPinKey(null, '/work/app', 'self-1'));
  assert.equal(localPinKey(null, 'C:/Proj/Demo/', 'self-1'), localPinKey('self-1', 'c:\\proj\\demo', 'self-1'));
});

test('read/write/setLocalPin persists local pins in storage', () => {
  const s = memStorage();
  let pins = readLocalPins(s);
  assert.deepEqual(pins, {});

  pins = setLocalPin(pins, null, '/work/a', true, 'self-1');
  pins = setLocalPin(pins, 'sh-1', '/work/a', true, 'self-1');
  writeLocalPins(pins, s);

  const loaded = readLocalPins(s);
  assert.equal(isLocalPinned(loaded, 'self-1', '/work/a', 'self-1'), true);
  assert.equal(isLocalPinned(loaded, 'sh-1', '/work/a', 'self-1'), true);
  assert.equal(isLocalPinned(loaded, 'sh-2', '/work/a', 'self-1'), false);

  const unpinned = setLocalPin(loaded, 'sh-1', '/work/a', false, 'self-1');
  writeLocalPins(unpinned, s);
  assert.equal(isLocalPinned(readLocalPins(s), 'sh-1', '/work/a', 'self-1'), false);
  assert.equal(isLocalPinned(readLocalPins(s), null, '/work/a', 'self-1'), true);
});
