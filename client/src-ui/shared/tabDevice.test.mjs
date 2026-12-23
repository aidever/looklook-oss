import assert from 'node:assert/strict';
import test from 'node:test';

import { resolveTabDevice } from './tabDevice.js';

const t = (k) => ({ 'devices.unnamed': 'Unnamed', 'devices.this_computer': 'This computer' }[k] ?? k);
const devA = { id: 'dev-a', name: 'MacBook', online: true };
const devB = { id: 'dev-b', name: 'Linux Box', online: false };
const multiDevices = {
  ready: true,
  multi: true,
  localOnly: false,
  pinned: null,
  def: 'dev-a',
  items: [devA, devB],
  byId: (id) => [devA, devB].find((d) => d.id === id) ?? null,
};

test('multi-device: never falls back to first device when owner is unknown', () => {
  assert.deepEqual(
    resolveTabDevice({ devices: multiDevices, status: { device: { name: 'MacBook' } }, t, rtc: false }),
    { devId: null, dev: null, name: '' },
  );
  assert.deepEqual(
    resolveTabDevice({ devices: multiDevices, status: { device: { name: 'MacBook' } }, t, ownerDev: 'self', rtc: true }),
    { devId: null, dev: null, name: '' },
  );
  assert.deepEqual(
    resolveTabDevice({ devices: multiDevices, status: { device: { name: 'MacBook' } }, t, ownerDev: 'dev-missing', rtc: false }),
    { devId: null, dev: null, name: '' },
  );
});

test('multi-device: resolves real device from ownerDev or cachedDev before connecting', () => {
  assert.deepEqual(
    resolveTabDevice({ devices: multiDevices, status: null, t, ownerDev: 'dev-b', rtc: false }),
    { devId: 'dev-b', dev: devB, name: 'Linux Box' },
  );
  assert.deepEqual(
    resolveTabDevice({ devices: multiDevices, status: null, t, cachedDev: 'dev-b', rtc: true }),
    { devId: 'dev-b', dev: devB, name: 'Linux Box' },
  );
  assert.deepEqual(
    resolveTabDevice({ devices: multiDevices, status: null, t, ownerDev: 'self', cachedDev: 'dev-b', rtc: true }),
    { devId: 'dev-b', dev: devB, name: 'Linux Box' },
  );
  assert.deepEqual(
    resolveTabDevice({ devices: multiDevices, status: null, t, ownerDev: 'self', rtc: false }),
    { devId: 'dev-a', dev: devA, name: 'MacBook' },
  );
});

test('multi-device: terminalDev takes priority over persisted ownerDev and cachedDev', () => {
  assert.deepEqual(
    resolveTabDevice({ devices: multiDevices, status: null, t, terminalDev: 'dev-b', ownerDev: 'dev-a', cachedDev: 'dev-a' }),
    { devId: 'dev-b', dev: devB, name: 'Linux Box' },
  );
});

test('not ready: returns empty instead of cached status or this computer', () => {
  const loading = { ready: false, multi: false, localOnly: false, pinned: null, def: null, items: [], byId: () => null };
  assert.deepEqual(
    resolveTabDevice({ devices: loading, status: { device: { name: 'MacBook' } }, t, ownerDev: 'dev-b', rtc: true }),
    { devId: null, dev: null, name: '' },
  );
  assert.deepEqual(
    resolveTabDevice({ devices: loading, status: { device: { name: 'MacBook' } }, t, rtc: true }),
    { devId: null, dev: null, name: '' },
  );
});

test('single-device, pinned, and local-only modes resolve accurately without mislabeling other devices', () => {
  const single = { ready: true, multi: false, localOnly: false, pinned: null, def: 'dev-a', items: [devA], byId: (id) => (id === 'dev-a' ? devA : null) };
  assert.deepEqual(resolveTabDevice({ devices: single, status: null, t, rtc: true }), { devId: null, dev: devA, name: 'MacBook' });
  assert.deepEqual(resolveTabDevice({ devices: single, status: null, t, ownerDev: 'dev-b', rtc: true }), { devId: null, dev: null, name: '' });

  const pinned = { ready: true, multi: false, localOnly: true, pinned: 'dev-b', def: 'dev-b', items: [devB], byId: (id) => (id === 'dev-b' ? devB : null) };
  assert.deepEqual(resolveTabDevice({ devices: pinned, status: null, t, rtc: true }), { devId: null, dev: devB, name: 'Linux Box' });
  assert.deepEqual(resolveTabDevice({ devices: pinned, status: null, t, ownerDev: 'dev-a', rtc: true }), { devId: null, dev: null, name: '' });

  const localOnly = { ready: true, multi: false, localOnly: true, pinned: null, def: 'dev-a', items: [], byId: () => null };
  assert.deepEqual(resolveTabDevice({ devices: localOnly, status: { settings: { device_name: 'Office PC' } }, t, rtc: false }), { devId: null, dev: null, name: 'Office PC' });
  assert.deepEqual(resolveTabDevice({ devices: localOnly, status: null, t, rtc: false }), { devId: null, dev: null, name: 'This computer' });

  const rtcEmpty = { ready: true, multi: false, localOnly: false, pinned: null, def: null, items: [], byId: () => null };
  assert.deepEqual(resolveTabDevice({ devices: rtcEmpty, status: null, t, rtc: true }), { devId: null, dev: null, name: '' });
});
