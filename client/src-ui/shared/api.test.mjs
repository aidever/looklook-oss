import assert from 'node:assert/strict';
import test from 'node:test';

const store = new Map();
globalThis.localStorage = { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => store.set(k, String(v)), removeItem: (k) => store.delete(k) };
globalThis.Event = class { constructor(t) { this.type = t; } };
globalThis.location = { href: 'https://myth.looklook.dev/' };

test('a queued chat write rechecks actor, delivery stream and device before HTTP dispatch', async t => {
  const w = { dispatchEvent() {} };
  w.top = w;
  globalThis.window = w;
  const client = await import('../../client-sdk/api.js?mode=queued-actor');
  const original = globalThis.fetch;
  const sent = [];
  globalThis.fetch = async path => {sent.push(path);return Response.json({delivered:true})};
  t.after(()=>{globalThis.fetch=original});
  client.configureDevices({multi:true, def:'A', selected:'B', devices:[{id:'A'},{id:'B'}]});
  let actor=1;
  for (const change of ['actor','stream','owner']){
    const start = actor;
    let live=true;
    client.rememberTerminals('B',['abcdefg2']);
    const entered=Promise.withResolvers();
    const held=Promise.withResolvers();
    const slot=client.withPeerSlot('B',{prio:'interactive'},()=>{entered.resolve();return held.promise});
    await entered.promise;
    const pending=client.api.post('/instances/abcdefg2/chat/'+(change==='actor'?'input':'permission'),
      {id:23},{canSend:()=>live && actor===start});
    await new Promise(resolve=>setImmediate(resolve));
    if(change==='actor')actor++;
    if(change==='stream')live=false;
    if(change==='owner')client.rememberTerminals('A',['abcdefg2']);
    held.resolve();
    await assert.rejects(pending,{status:504,code:'REQUEST_NOT_SENT'});
    await slot;
  }
  assert.deepEqual(sent,[]);
  await client.api.post('/instances/abcdefg2/chat/input',{text:'confirmed'});
  assert.deepEqual(sent,['/api/instances/abcdefg2/chat/input']);
});

test('a queued deep-link write rechecks the owner discovered during routing', async t => {
  globalThis.window = { dispatchEvent() {} };
  window.top = window;
  const client = await import('../../client-sdk/api.js?mode=deep-link');
  client.configureDevices({ multi: true, def: 'A', selected: 'A', devices: [{ id: 'A' }, { id: 'B', online: true }] });
  const writes = [];
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    if (options.method === 'POST') writes.push(path);
    const remote = options.headers['X-LL-Device'] === 'B';
    return Response.json({ items: remote ? ['abcdefg2'] : [] });
  });
  const held = Promise.withResolvers();
  const slot = client.withPeerSlot('B', { prio: 'interactive' }, () => held.promise);
  const pending = client.api.post('/instances/abcdefg2/chat/input', { text: 'check' });
  await new Promise(resolve => setImmediate(resolve));
  const discovered = client.terminalDevice('abcdefg2');
  client.rememberTerminals('A', ['abcdefg2']);
  held.resolve();
  await slot;
  assert.equal(discovered, 'B');
  await assert.rejects(pending, { code: 'REQUEST_NOT_SENT' });
  assert.deepEqual(writes, []);
});

test('queued mutations cannot cross a device scope or session owner change', async t => {
  globalThis.window = { dispatchEvent() {} };
  window.top = window;
  const client = await import('../../client-sdk/api.js?mode=queued-scope');
  const writes = [];
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    writes.push([path, options.headers['X-LL-Device']]);
    return Response.json({ delivered: true });
  });
  const refresh = (peer = { id: 'B' }) => client.configureDevices({
    multi: true, def: 'A', selected: 'B', devices: [{ id: 'A' }, peer, { id: 'C' }],
  });
  const local = () => client.configureDevices({ multi: false, def: 'A' });
  const move = () => client.rememberTerminals('A', ['abcdefg2']);
  const cases = [
    ['post', '/instances/abcdefg2/chat/input', local],
    ['post', '/instances/abcdefg2/chat/branch', move],
    ['post', '/instances/abcdefg2/chat/interrupt?turn=2', move],
    ['post', '/instances/abcdefg2/chat/super/control', move],
    ['patch', '/instances/abcdefg2', move],
    ['del', '/instances/abcdefg2', move],
    ['post', '/instances', () => { local(); refresh(); }],
    ['put', '/projects', () => refresh({ id: 'D' })],
    ['post', '/instances/abcdefg2/start', () => refresh({ id: 'B', access_mode: 'shared' })],
  ];
  for (const [method, path, change] of cases) {
    refresh();
    client.rememberTerminals('B', ['abcdefg2']);
    const held = Promise.withResolvers();
    const slot = client.withPeerSlot('B', { prio: 'interactive' }, () => held.promise);
    const pending = client.deviceApi('B')[method](path);
    await new Promise(resolve => setImmediate(resolve));
    change();
    held.resolve();
    await slot;
    await assert.rejects(pending, { code: 'REQUEST_NOT_SENT' }, path);
  }
  assert.deepEqual(writes, []);
  refresh();
  const stillValid = client.api.post('/instances/abcdefg2/chat/interrupt');
  refresh({ id: 'B', name: 'renamed' });
  await stillValid;
  assert.deepEqual(writes, [['/api/instances/abcdefg2/chat/interrupt', 'B']]);
});

test('an RTC write follows the pinned peer only while its relay remains unchanged', async t => {
  globalThis.window = { top: { __llrtc: {} }, dispatchEvent() {} };
  const client = await import('../../client-sdk/api.js?mode=pinned-write');
  const pin = via => client.configureDevices({ multi: true, selected: 'B', def: 'B',
    devices: [{ id: 'B', shared: true, via }] });
  const sent = [];
  t.mock.method(globalThis, 'fetch', async (_, options) => {
    sent.push([options.headers['X-LL-Device'], options.headers['X-Looklook-Shared']]);
    return Response.json({ delivered: true });
  });
  pin('oldHost');
  const pending = client.deviceApi('B').post('/instances/abcdefg2/chat/branch');
  pin('newHost');
  await assert.rejects(pending, { code: 'REQUEST_NOT_SENT' });
  await client.deviceApi('B').post('/instances/abcdefg2/chat/branch');
  assert.deepEqual(sent, [['newHost', 'B']]);
});

test('a failed lookup cannot redirect an unowned write to the selected peer', async t => {
  globalThis.window = { top: { __llrtc: {} }, dispatchEvent() {} };
  const client = await import('../../client-sdk/api.js?mode=unowned');
  client.configureDevices({ multi: true, selected: 'B', def: 'A', devices: [{ id: 'A', online: true }, { id: 'B', online: true }] });
  const writes = [];
  t.mock.method(globalThis, 'fetch', async (_, options) => {
    if (options.method === 'POST') writes.push(options.headers['X-LL-Device']);
    return Response.json({ items: [] });
  });
  await assert.rejects(client.api.post('/instances/abcdefg2/chat/input'), { code: 'REQUEST_NOT_SENT' });
  const pending = client.api.post('/instances');
  client.configureDevices({ multi: true, selected: 'A', def: 'A', devices: [{ id: 'A', online: true }, { id: 'B', online: true }] });
  await assert.rejects(pending, { code: 'REQUEST_NOT_SENT' });
  await client.deviceApi('B').post('/instances');
  assert.deepEqual(writes, ['B']);
});

test('deviceTransport and headers for local/LAN shared PCs (non-rtc)', async t => {
  const w = { dispatchEvent() {} };
  w.top = w;
  globalThis.window = w;
  const api = await import(`../../client-sdk/api.js?mode=local&t=${Date.now()}`);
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
  assert.equal(api.browserViewerRoot('self', {}), '/api/browser');
  assert.equal(api.browserViewerSource('/api/browser/profiles/notes/web/'), '/api/browser/profiles/notes/web/');
  assert.throws(() => api.browserViewerRoot('x-1', {}), /固定到选中的电脑/);
  t.mock.method(globalThis, 'fetch', async () => Response.json({ items: [], viewer_paths: true }));
  await api.fetchDevices();
  assert.equal(api.browserViewerRoot('x-1', {}), '/api/browser/peer/x-1');
  assert.throws(() => api.browserViewerRoot('../other', {}), /无法确认/);
});

test('a stale request for B cannot fall through to A when its scope closes', async () => {
  const w = { dispatchEvent() {} };
  w.top = w;
  globalThis.window = w;
  const api = await import(`../../client-sdk/api.js?mode=scope&t=${Date.now()}`);
  const original = globalThis.fetch;
  let count = 0;
  globalThis.fetch = async () => { count++; return new Response('{}'); };
  try {
    api.configureDevices({ multi: true, def: 'A', selected: 'B', devices: [{ id: 'A' }, { id: 'B' }] });
    const remote = api.deviceApi('B');
    api.configureDevices({ multi: false, def: 'A', devices: [] });
    await assert.rejects(remote.put('/projects', { items: [] }), { code: 'DEVICE_OFFLINE' });
    assert.equal(count, 0);
  } finally {
    globalThis.fetch = original;
  }
});

test('fetchDevices in rtcMode discovers shared PCs and invalidates removed entries', async () => {
  let asked = 0;
  globalThis.window = { top: { __llrtc: {} }, dispatchEvent() {} };
  globalThis.fetch = async (url, opts) => {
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
      const items = opts.headers['X-LL-Device'] === 'devA' && asked === 1 ? [{ id: 'x-test', online: true }] : [];
      return new Response(JSON.stringify({ items }), { status: 200 });
    }
    throw new Error(`unexpected fetch: ${url}`);
  };
  const api = await import(`../../client-sdk/api.js?mode=rtc&t=${Date.now()}`);
  const first = await api.fetchDevices();
  assert.equal(first.items.length, 2);
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(asked, 2);
  const next = await api.fetchDevices();
  assert.equal(next.items.length, 3);
  api.configureDevices({ multi: true, def: 'devA', selected: 'x-test', devices: next.items });
  assert.deepEqual(api.deviceTransport('x-test'), { outer: 'devA', shared: 'x-test' });
  const caps = { viewer_rtc: true };
  assert.throws(() => api.browserViewerRoot('x-test', caps), /远程入口/);
  window.top.__llrtc.viewerPaths = true;
  assert.throws(() => api.browserViewerRoot('x-test', {}), /远程入口/);
  assert.equal(api.browserViewerRoot('x-test', caps), '/api/browser/peer/devA/shared/x-test');
  for (const sub of ['notes/web/', '%40lab/workspace-view/lease_1/web/']) {
    const path = api.browserViewerRoot('x-test', caps) + '/profiles/' + sub;
    const src = api.browserViewerSource(path);
    assert.equal(src, path + '?socket_worker=false');
    assert.equal(new URL('api/websockets', new URL(src, location.href)).href,
      new URL(path + 'api/websockets', location.href).href);
  }
  assert.equal(api.browserViewerRoot('direct-test', caps), '/api/browser/peer/direct-test');
  api.sharedChangedOn('devA');
  assert.equal((await api.fetchDevices()).items.length, 2);
  api.configureDevices({ multi: true, def: 'devA', selected: 'devA', devices: first.items });
  assert.deepEqual(api.deviceTransport('devA'), { outer: 'devA', shared: null });
  assert.throws(() => api.browserViewerRoot('x-test', caps), /无法确认/);
  assert.equal(api.browserViewerRoot(null, caps), '/api/browser/peer/devA');
});

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('fallback peer scheduler: local bypass, slow lane=1, fast lane=3 total / 2 per dev, 60s TTL, priority & AbortController', async () => {
  const w = { dispatchEvent() {} };
  w.top = w;
  globalThis.window = w;
  const api = await import(`../../client-sdk/api.js?mode=sched&t=${Date.now()}`);

  let clock = 1000;
  const sched = api.createPeerScheduler({ now: () => clock });

  // 1. 慢道（未成功过）：全局最多 1 条，不同电脑也要排队
  const s1 = deferred();
  const s2 = deferred();
  const started = [];
  const p1 = sched.run('devA', { prio: 'view' }, (sig) => {
    assert.ok(sig instanceof AbortSignal, '每个请求都带 AbortSignal');
    started.push('A1');
    return s1.promise;
  });
  const p2 = sched.run('devB', { prio: 'view' }, () => {
    started.push('B1');
    return s2.promise;
  });
  // 本机请求（device=null）不排队，立刻执行
  let localRan = false;
  await sched.run(null, { prio: 'background' }, (sig) => {
    assert.ok(sig instanceof AbortSignal);
    localRan = true;
    return 'local';
  });
  assert.equal(localRan, true);
  assert.deepEqual(started, ['A1'], '慢道全局并发上限为 1');

  // 503 响应不算成功，不能升入快道
  s1.resolve({ status: 503 });
  await p1;
  assert.equal(sched.isFast('devA'), false);
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(started, ['A1', 'B1']);

  // B1 返回 200 → 升入快道，且不泄漏慢道槽位
  s2.resolve({ status: 200 });
  await p2;
  assert.equal(sched.isFast('devB'), true);
  assert.deepEqual(sched.stats(), { fastActive: 0, slowActive: 0, interactiveActive: 0, queued: 0 });

  // 2. 快道：每台最多 2 条、全局最多 3 条；同时慢道仍可独立占 1 条
  sched.markSuccess('devC');
  const f = [deferred(), deferred(), deferred(), deferred(), deferred()];
  const fastStarted = [];
  const fp = [
    sched.run('devB', { prio: 'view' }, () => (fastStarted.push('B-1'), f[0].promise)),
    sched.run('devB', { prio: 'view' }, () => (fastStarted.push('B-2'), f[1].promise)),
    sched.run('devB', { prio: 'view' }, () => (fastStarted.push('B-3'), f[2].promise)), // devB 第 3 条被每台上限 2 挡住
    sched.run('devC', { prio: 'view' }, () => (fastStarted.push('C-1'), f[3].promise)), // devC 占快道第 3 条
    sched.run('devC', { prio: 'view' }, () => (fastStarted.push('C-2'), f[4].promise)), // 快道全局 3 条满
  ];
  assert.deepEqual(fastStarted, ['B-1', 'B-2', 'C-1'], '快道共 3 条、每台 2 条');

  // 此时慢道 devA 仍可跑 1 条（不互相堵死）
  const slowD = deferred();
  let slowRan = false;
  const sp = sched.run('devA', { prio: 'background' }, () => {
    slowRan = true;
    return slowD.promise;
  });
  assert.equal(slowRan, true);

  // 3. 队列按优先级出队（interactive 0 > view 1 > background 2 > bulk 3）
  const prioOrder = [];
  const prioPs = [
    sched.run('devC', { prio: 'bulk' }, () => prioOrder.push('bulk')),
    sched.run('devC', { prio: 'background' }, () => prioOrder.push('bg')),
    sched.run('devC', { prio: 'interactive' }, () => prioOrder.push('inter')),
    sched.run('devC', { prio: 'view' }, () => prioOrder.push('view')),
  ];
  for (const d of f) d.resolve({ status: 200 });
  slowD.resolve({ status: 200 });
  await Promise.all([...fp, sp, ...prioPs]);
  assert.deepEqual(prioOrder, ['inter', 'view', 'bg', 'bulk']);

  // 4. 超过 60 s 后退出快道回到慢道
  clock += 60_000;
  assert.equal(sched.isFast('devB'), false);
  assert.equal(sched.isFast('devC'), false);

  // 5. AbortSignal 与 deadline 取消排队中的请求
  const hold = deferred();
  const hp = sched.run('devX', { prio: 'view' }, () => hold.promise);
  const extCtrl = new AbortController();
  const abP = sched.run('devY', { prio: 'view', signal: extCtrl.signal }, () => 'never');
  const dlP = sched.run('devZ', { prio: 'background', deadline: 20 }, () => 'never');
  extCtrl.abort();
  await assert.rejects(abP, (e) => e.name === 'AbortError');
  await assert.rejects(dlP, (e) => e.name === 'AbortError');
  hold.resolve({ status: 200 });
  await hp;
  assert.deepEqual(sched.stats(), { fastActive: 0, slowActive: 0, interactiveActive: 0, queued: 0 });
});

test('a stalled view request does not delay actions on another computer', async () => {
  const { createPeerScheduler } = await import('./api.js');
  const sched = createPeerScheduler({ interactiveQueueMs: 25 });
  const view = deferred();
  const held = sched.run('stale', { prio: 'view' }, () => view.promise);
  const active = deferred();
  const clicked = sched.run('healthy', { prio: 'interactive' }, () => active.promise);
  assert.equal(sched.stats().interactiveActive, 1);
  let wasSent = false;
  await assert.rejects(
    sched.run('other', { prio: 'interactive' }, () => { wasSent = true; }),
    (e) => e.code === 'REQUEST_NOT_SENT',
  );
  active.resolve({ status: 200 });
  await clicked;
  assert.equal(wasSent, false);
  view.resolve();
  await held;
});

test('opening an unowned session prefers the selected device and cancels obsolete lookup reads', async () => {
  const w = { dispatchEvent() {} };
  w.top = w;
  globalThis.window = w;
  const m = await import(`../../client-sdk/api.js?mode=lookup&t=${Date.now()}`);
  m.configureDevices({
    multi: true, selected: 'wanted', def: 'self',
    devices: [{ id: 'self', online: true }, { id: 'slow', online: true }, { id: 'wanted', online: true }],
  });
  let slowSignal;
  globalThis.fetch = async (url, { signal, headers }) => {
    assert.equal(url, '/api/instances');
    if (headers['X-LL-Device'] === 'slow') {
      slowSignal = signal;
      return new Promise((_, reject) => signal.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')), { once: true }));
    }
    return Response.json({ items: headers['X-LL-Device'] === 'wanted' ? [{ id: 'session1' }] : [] });
  };
  assert.equal(await m.locateTerminal('session1'), 'wanted');
  assert.equal(slowSignal?.aborted, true);
});

test('shared links never re-upload old cache or restore a deletion from a late response', async (t) => {
  const { platform } = await import('./platform.js');
  const links = await import('./directShared.js');
  const item = { id: 'cloud-id', url: 'http://pc.test', remark: 'PC' };
  links.addDirect(item.url, item.remark);
  const post = t.mock.method(platform, 'post', async () => item);
  const get = t.mock.method(platform, 'get', async () => ({ items: [] }));
  await links.syncDirectShared(true, { force: true });
  assert.deepEqual(links.listDirect(), []);
  assert.equal(post.mock.callCount(), 0);

  await links.addDirectCloud(item.url, item.remark, true);
  const pending = deferred();
  get.mock.mockImplementation(() => pending.promise);
  t.mock.method(platform, 'del', async () => {});
  const refresh = links.syncDirectShared(true, { force: true });
  await links.removeDirectCloud(item.id, true);
  pending.resolve({ items: [item] });
  await refresh;
  assert.deepEqual(links.listDirect(), []);
});

test('archived links resolve the owning device even when missing from active sessions', async () => {
  const w = { dispatchEvent() {} };
  w.top = w;
  globalThis.window = w;
  const api = await import(`../../client-sdk/api.js?mode=archives&t=${Date.now()}`);
  api.configureDevices({ multi: true, def: 'local', selected: 'local', devices: [{ id: 'local', online: true }, { id: 'other', online: true }] });
  globalThis.fetch = async (url, opts) => {
    const other = opts.headers['X-LL-Device'] === 'other';
    if (url === '/api/instances') return Response.json({ items: [] });
    if (url === '/api/instances/abcde234' && other) return Response.json({ id: 'abcde234', archived_at: 123 });
    return Response.json({}, { status: 404 });
  };
  assert.equal(await api.locateTerminal('abcde234'), 'other');
});

test('direct shared PC validates before saving and routes sessions and files without a relay', async (t) => {
  const { platform } = await import('./platform.js');
  const links = await import('./directShared.js');
  let active = [];
  const bridge = {
    sharedDevices: () => active,
    removeShared: () => { active = []; },
    prepareShared: async (url, code) => {
      if (code !== 'sample') throw new Error('SHARED_PC_CODE_WRONG');
      return (id, name) => { active = [{ id, url, name, online: true, has_code: true }]; };
    },
  };
  globalThis.window = { top: { __llrtc: bridge }, dispatchEvent() {} };
  const post = t.mock.method(platform, 'post', async (_, data) => ({ ...data, id: '99' }));
  t.mock.method(platform, 'del', async () => {});
  await assert.rejects(links.connectDirect('http://pc.test', 'sample', 'PC', true), { code: 'SHARED_PC_HTTPS' });
  await assert.rejects(links.connectDirect('pc.test', '', 'PC', true), { code: 'SHARED_PC_CODE_REQUIRED' });
  await assert.rejects(links.connectDirect('pc.test', 'wrong', 'PC', true), { code: 'SHARED_PC_CODE_WRONG' });
  assert.equal(post.mock.callCount(), 0);
  await links.connectDirect('pc.test', 'sample', 'PC', true);
  assert.deepEqual(post.mock.calls[0].arguments, ['/shared-pcs', { url: 'https://pc.test', remark: 'PC' }]);
  assert.equal(store.get('ll.shared.direct').includes('sample'), false);
  const requests = [];
  globalThis.fetch = async (url, opts) => {
    if (url === '/_ll/devices') return Response.json({ items: [{ id: 'own', online: false }], default: 'own' });
    requests.push([url, opts.headers]);
    return Response.json({ items: [] });
  };
  const api = await import('../../client-sdk/api.js?direct');
  const list = await api.fetchDevices();
  assert.equal(list.items[1].shared, true);
  api.configureDevices({ multi: true, selected: 'direct-99', def: 'own', devices: list.items });
  await api.deviceApi('direct-99').get('/instances');
  await api.deviceApi('direct-99').get('/fs/list');
  assert.deepEqual(requests.map(([url, h]) => [url, h['X-LL-Device'], h['X-Looklook-Shared']]), [
    ['/api/instances', 'direct-99', undefined], ['/api/fs/list', 'direct-99', undefined],
  ]);
  await links.removeDirectCloud('99', true);
  assert.equal((await api.fetchDevices()).items.length, 1);
});

test('setLiveOwners keeps active sessions routed when rememberTerminals exceeds MAX_OWNERS', async () => {
  const w = { dispatchEvent() {} };
  w.top = w;
  globalThis.window = w;
  const api = await import(`../../client-sdk/api.js?mode=liveowners&t=${Date.now()}`);
  api.configureDevices({
    multi: true,
    def: 'devA',
    selected: 'devA',
    devices: [
      { id: 'devA', online: true },
      { id: 'devB', online: true },
    ],
  });
  const liveMap = new Map();
  for (let i = 0; i < 350; i++) liveMap.set(`a${i}`, 'self');
  for (let i = 0; i < 400; i++) liveMap.set(`b${i}`, 'devB');
  api.setLiveOwners(liveMap);

  // 即使 rememberTerminals 超过 512 条上限，活动会话归属也不会被淘汰。
  const flood = Array.from({ length: 600 }, (_, i) => ({ id: `old${i}` }));
  api.rememberTerminals('devB', flood);
  assert.equal(api.terminalDevice('a0'), 'devA');
  assert.equal(api.terminalDevice('a349'), 'devA');
  assert.equal(api.terminalDevice('b0'), 'devB');
  assert.equal(api.terminalDevice('b399'), 'devB');

  // 设备级子路径不能被当成终端 id 触发 locate()，应按当前选中的 devB 正常路由。
  api.configureDevices({
    multi: true,
    def: 'devA',
    selected: 'devB',
    devices: [
      { id: 'devA', online: true },
      { id: 'devB', online: true },
    ],
  });
  const requests = [];
  globalThis.fetch = async (url, opts) => {
    requests.push([url, opts?.headers?.['X-LL-Device'] ?? null]);
    return Response.json({ items: [] });
  };
  await api.deviceApi(undefined).get('/instances/events');
  await api.deviceApi(undefined).get('/instances/idle');
  await api.deviceApi(undefined).get('/instances/archived');
  assert.deepEqual(requests, [
    ['/api/instances/events', 'devB'],
    ['/api/instances/idle', 'devB'],
    ['/api/instances/archived', 'devB'],
  ]);

  api.setLiveOwners(null);
});

test('聊天发送回执中断或损坏时结果未知，POST 不重放，明确的拒绝保留原因', async () => {
  const saved = globalThis.fetch;
  const api = await import('../../client-sdk/api.js?mode=receipt');
  api.configureDevices({ multi: false, def: 'test', devices: [{ id: 'test' }] });
  const client = api.deviceApi('test');
  const replies = [
    () => new Response(new ReadableStream({ start(c) { c.error(new TypeError('lost')); } })),
    () => new Response('{"delivered":', { headers: { 'content-type': 'application/json' } }),
    () => new Response('lost', { status: 502 }),
    () => { throw new TypeError('offline'); },
    () => Response.json({ error: { code: 'FORBIDDEN' } }, { status: 403 }),
    () => Response.json({ delivered: true }),
  ];
  let calls = 0;
  globalThis.fetch = async (_, opts) => {
    assert.equal(opts.method, 'POST');
    return replies[calls++]();
  };
  const send = () => client.post('/instances/abc/chat/input', { text: 'message' });
  try {
    for (let i = 0; i < 4; i++) {
      await assert.rejects(send(), { code: 'CHAT_RECEIPT_UNKNOWN' });
      assert.equal(calls, i + 1);
    }
    await assert.rejects(send(), { code: 'FORBIDDEN' });
    assert.deepEqual(await send(), { delivered: true });
  } finally {
    globalThis.fetch = saved;
  }
});

test('refreshing device access cancels queued writes even if the address stays the same', async t => {
  globalThis.window = { dispatchEvent() {} };
  window.top = window;
  const client = await import('../../client-sdk/api.js?mode=access-refresh');
  let peer;
  const sent = [];
  t.mock.method(globalThis, 'fetch', async path => {
    if (path === '/api/rtc/devices') return Response.json({ default: 'A', items: [{ id: 'A' }, peer] });
    sent.push(path);
    return Response.json({ delivered: true });
  });
  const refresh = async (shared, access_mode) => {
    peer = { id: 'B', shared, access_mode };
    const list = await client.fetchDevices();
    client.configureDevices({ multi:true, selected:'B', def:list.default, devices:list.items });
  };
  for (const shared of [false, true]) {
    await refresh(shared, 'exclusive');
    const held = Promise.withResolvers();
    const slot = client.withPeerSlot('B', { prio:'interactive' }, () => held.promise);
    const pending = client.deviceApi('B').post('/instances/abcdefg2/chat/input');
    await new Promise(resolve => setImmediate(resolve));
    await refresh(shared, 'shared');
    held.resolve();
    await slot;
    await assert.rejects(pending, {code:'REQUEST_NOT_SENT'});
  }
  assert.deepEqual(sent, []);
});

for (const rtc of [false, true]) {
  test(`${rtc ? 'RTC' : 'local'} default writes require uninterrupted access to the same device`, async t => {
    globalThis.window = { dispatchEvent() {} };
    window.top = rtc ? { __llrtc: {} } : window;
    const client = await import(`../../client-sdk/api.js?default-route=${rtc}`);
    const sent = [];
    t.mock.method(globalThis, 'fetch', async (_, options) => {
      sent.push(options.headers['X-LL-Device']);
      return Response.json({ delivered: true });
    });
    const configure = (access_mode, id = 'A') => client.configureDevices({
      multi: false, def: id, devices: [{ id, access_mode, terminals:['abcdefg2'] }],
    });
    const post = () => client.deviceApi('A').post('/instances/abcdefg2/chat/input', {text:'only A'});
    for (const invalidate of [
      () => configure('shared'),
      () => { configure('shared'); configure('exclusive'); },
      () => { client.configureDevices({multi:false,def:'A'}); configure('exclusive'); },
      () => client.configureDevices({multi:false,def:null}),
      () => client.configureDevices({multi:false,def:null,devices:[{id:'A',access_mode:'exclusive'}]}),
      () => { client.rememberTerminals('B',['abcdefg2']); client.rememberTerminals('A',['abcdefg2']); },
      () => { client.setLiveOwners(new Map([['abcdefg2','B']])); client.setLiveOwners(new Map([['abcdefg2','A']])); },
    ]) {
      configure('exclusive');
      const pending = post();
      invalidate();
      await assert.rejects(pending,{code:'REQUEST_NOT_SENT'});
    }
    assert.deepEqual(sent, []);
    client.setLiveOwners(null);
    configure('exclusive');
    client.rememberTerminals('self',['abcdefg2']);
    const valid = post();
    configure('exclusive');
    await valid;
    assert.deepEqual(sent, [rtc ? 'A' : undefined]);
  });
}

test('an unapplied device list cannot change the configured local device or session owner', async t => {
  globalThis.window = { dispatchEvent() {} };
  window.top = window;
  const client = await import('../../client-sdk/api.js?stale-device-list');
  const sent = [];
  t.mock.method(globalThis,'fetch',async (path, options) => {
    if (path === '/api/rtc/devices') return Response.json({default:'B',items:[{id:'A',terminals:['abcdefg2']},{id:'B'}]});
    sent.push(options.headers['X-LL-Device']);
    return Response.json({delivered:true});
  });
  client.configureDevices({multi:true,def:'A',selected:'B',devices:[{id:'A'},{id:'B',terminals:['abcdefg2']}]});
  await client.fetchDevices();
  assert.equal(client.ownDevice(), 'A');
  assert.equal(client.terminalDevice('abcdefg2'), 'B');
  await client.api.post('/instances/abcdefg2/chat/input');
  assert.deepEqual(sent,['B']);
});

test('shared endpoint replacement invalidates queued imports and session writes', async t => {
  globalThis.window = { dispatchEvent() {} };
  window.top = window;
  const client = await import('../../client-sdk/api.js?shared-replace');
  const configure = url => client.configureDevices({multi:true,def:'A',selected:'B',devices:[
    {id:'A'}, {id:'B',shared:true,url,terminals:['abcdefg2']},
  ]});
  const sent = [];
  t.mock.method(globalThis,'fetch',async (path) => {sent.push(path);return Response.json({delivered:true});});
  for (const write of [
    () => client.api.post('/instances/abcdefg2/chat/input'),
    () => client.postFile('/pets/import', new Blob(['pet'])),
    () => client.apiFetch('/api/docs/import', {method:'POST',device:'B',body:new FormData()}),
  ]) {
    configure('https://old.test');
    const held = Promise.withResolvers();
    const slot = client.withPeerSlot('B',{prio:'interactive'},()=>held.promise);
    const pending = write();
    configure('https://new.test');
    held.resolve();
    await slot;
    await assert.rejects(pending, {code:'REQUEST_NOT_SENT'});
  }
  assert.deepEqual(sent,[]);
});

test('unmounting the live list between ownership updates cannot revive a queued approval', async t => {
  globalThis.window = { dispatchEvent() {} };
  window.top = window;
  const client = await import('../../client-sdk/api.js?mode=remount');
  const sent = [];
  t.mock.method(globalThis, 'fetch', async path => {
    sent.push(path);
    return Response.json({});
  });
  client.configureDevices({ multi:true, def:'A', selected:'B', devices:[{id:'A'},{id:'B'}] });
  const live = id => client.setLiveOwners(id ? new Map([['abcdefg2',id]]) : null);
  client.rememberTerminals('B',['abcdefg2']);
  live('B');
  const held = Promise.withResolvers();
  const slot = client.withPeerSlot('B', {prio:'interactive'}, () => held.promise);
  const pending = client.api.post('/instances/abcdefg2/chat/plan',{pending_id:7,choice:1});
  await new Promise(resolve=>setImmediate(resolve));
  for (const id of [null,'A',null,'B']) live(id);
  held.resolve();
  await slot;
  await assert.rejects(pending, {code:'REQUEST_NOT_SENT'});
  assert.deepEqual(sent, []);
});
