import assert from 'node:assert/strict';
import test from 'node:test';

const store = new Map();
globalThis.localStorage = { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => store.set(k, String(v)), removeItem: (k) => store.delete(k) };
globalThis.Event = class { constructor(t) { this.type = t; } };
globalThis.location = { href: 'https://myth.looklook.dev/' };

test('deviceTransport and headers for local/LAN shared PCs (non-rtc)', async () => {
  const w = { dispatchEvent() {} };
  w.top = w;
  globalThis.window = w;
  const api = await import(`./api.js?mode=local&t=${Date.now()}`);
  api.configureDevices({
    multi: true,
    def: 'self',
    selected: 'x-1',
    devices: [
      { id: 'self', online: true },
      { id: 'x-1', shared: true, online: true },
    ],
  });
  assert.deepEqual(api.deviceTransport('self'), { outer: null, shared: null });
  assert.deepEqual(api.deviceTransport('x-1'), { outer: 'x-1', shared: null });
  assert.deepEqual(api.applyDeviceHeaders({}, 'x-1'), { 'X-LL-Device': 'x-1' });
  assert.equal(api.deviceUrlWith('/i/t1/', 'x-1'), '/i/t1/?__lldev=x-1');
});

test('fetchDevices in rtcMode does not probe hosts for relayed shared PCs (direct-only)', async () => {
  let asked = 0;
  globalThis.window = { top: { __llrtc: {} }, dispatchEvent() {} };
  globalThis.fetch = async (url) => {
    if (url === '/_ll/devices') {
      return new Response(
        JSON.stringify({
          default: 'devA',
          items: [
            { id: 'devA', name: 'Mac', os: 'darwin', online: true, terminals: ['t0'] },
            { id: 'devB', name: 'OldPC', os: 'linux', online: true, terminals: [] },
          ],
        }),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      );
    }
    if (url === '/api/rtc/shared') {
      asked += 1;
      return new Response(JSON.stringify({ items: [] }), { status: 200 });
    }
    throw new Error(`unexpected fetch: ${url}`);
  };
  const api = await import(`./api.js?mode=rtc&t=${Date.now()}`);
  const first = await api.fetchDevices();
  assert.equal(first.items.length, 2);
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(asked, 0);
  api.configureDevices({ multi: true, def: 'devA', selected: 'devA', devices: first.items });
  assert.deepEqual(api.deviceTransport('devA'), { outer: 'devA', shared: null });
});
