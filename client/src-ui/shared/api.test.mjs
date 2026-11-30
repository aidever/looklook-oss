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

test('fetchDevices + 2-hop routing for shared PCs in rtcMode', async () => {
  let changed = 0;
  let asked = 0;
  globalThis.window = { top: { __llrtc: {} }, dispatchEvent(e) { if (e.type === 'll-shared-devices') changed += 1; } };
  globalThis.fetch = async (url, opts = {}) => {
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
      if (opts.headers?.['X-LL-Device'] === 'devA') {
        return new Response(
          JSON.stringify({ items: [{ id: 'x-lab', name: 'Lab', os: 'linux', online: true, url: 'http://192.168.1.20:1234', has_code: true }] }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({ error: { code: 'REMOTE_FORBIDDEN' } }), { status: 403 });
    }
    throw new Error(`unexpected fetch: ${url}`);
  };
  const api = await import(`./api.js?mode=rtc&t=${Date.now()}`);
  // 设备列表不等各台电脑：第一次只有平台给的两台，共享电脑在后台问
  const first = await api.fetchDevices();
  assert.equal(first.items.length, 2);
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(asked, 2);
  assert.equal(changed, 1);
  const got = await api.fetchDevices();
  assert.equal(got.items.length, 3);
  // 刚问过：不再去连每台电脑
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(asked, 2);
  // 改过共享电脑后马上重新问
  api.sharedChangedOn('devA');
  await api.fetchDevices();
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(asked, 3);
  assert.equal(changed, 1);
  const shared = got.items.find((d) => d.id === 'x-lab');
  assert.equal(shared.shared, true);
  assert.equal(shared.via, 'devA');
  assert.equal(shared.via_name, 'Mac');

  api.configureDevices({ multi: true, def: 'devA', selected: 'x-lab', devices: got.items });
  assert.deepEqual(api.deviceTransport('devA'), { outer: 'devA', shared: null });
  assert.deepEqual(api.deviceTransport('x-lab'), { outer: 'devA', shared: 'x-lab' });
  assert.deepEqual(api.applyDeviceHeaders({}, 'x-lab'), { 'X-LL-Device': 'devA', 'X-Looklook-Shared': 'x-lab' });

  const xhrHeaders = {};
  api.applyDeviceHeaders({ setRequestHeader: (k, v) => { xhrHeaders[k] = v; } }, 'x-lab');
  assert.deepEqual(xhrHeaders, { 'X-LL-Device': 'devA', 'X-Looklook-Shared': 'x-lab' });

  assert.equal(
    api.deviceUrlWith('/api/instances/t1/download?path=%2Ftmp%2Fa', 'x-lab'),
    '/api/instances/t1/download?path=%2Ftmp%2Fa&__lldev=devA&__llshared=x-lab',
  );
});
