import assert from 'node:assert/strict';
import test from 'node:test';

import { createSubscriber, pollPathOf, withSince } from './subscribe.js';

class FakeEventSource {
  constructor(url, opts = {}) {
    this.url = url;
    this.opts = opts;
    this.readyState = 0; // CONNECTING
    this.closed = false;
    this.onopen = null;
    this.onerror = null;
    this.listeners = new Map();
  }

  addEventListener(type, fn) {
    let set = this.listeners.get(type);
    if (!set) {
      set = new Set();
      this.listeners.set(type, set);
    }
    set.add(fn);
  }

  removeEventListener(type, fn) {
    this.listeners.get(type)?.delete(fn);
  }

  emitOpen() {
    if (this.closed) return;
    this.readyState = 1;
    this.onopen?.({ type: 'open', target: this });
  }

  emitSnapshot(ver, data) {
    if (this.closed) return;
    const ev = { type: 'snapshot', data: JSON.stringify({ ver, data }), lastEventId: ver, target: this };
    for (const fn of [...(this.listeners.get('snapshot') ?? [])]) fn(ev);
  }

  emitError({ status, closed = false } = {}) {
    if (this.closed) return;
    this.readyState = closed ? 2 : 0;
    this.onerror?.({ type: 'error', status, target: this });
  }

  close() {
    this.closed = true;
    this.readyState = 2;
  }
}

function makeFakeDeps(overrides = {}) {
  const muxOpened = [];
  const nativeOpened = [];
  const pollCalls = [];
  let mode = 'mux';
  let rtc = false;
  const modeListeners = new Set();

  const deps = {
    isRtcMode: () => rtc,
    isMuxAvailable: () => mode === 'mux',
    openMuxEventSource: (url, opts) => {
      const es = new FakeEventSource(url, opts);
      muxOpened.push(es);
      return es;
    },
    openNativeEventSource: (url, opts) => {
      const es = new FakeEventSource(url, opts);
      nativeOpened.push(es);
      return es;
    },
    onModeChange: (fn) => {
      modeListeners.add(fn);
      return () => modeListeners.delete(fn);
    },
    isLocal: (dev) => !rtc && (!dev || dev === 'self'),
    headersFor: (dev) => (dev ? { 'X-LL-Device': dev } : {}),
    urlWithDevice: (url, dev) => {
      if (!dev) return url;
      const sep = url.includes('?') ? '&' : '?';
      return `${url}${sep}__lldev=${encodeURIComponent(dev)}`;
    },
    pollFetch: async (dev, path, opts) => {
      pollCalls.push({ dev, path, opts });
      return { polled: true, dev, path };
    },
    isHidden: () => false,
    pollTimeoutMs: 8000,
    reconnectMs: 15,
    ...overrides,
  };

  return {
    deps,
    muxOpened,
    nativeOpened,
    pollCalls,
    setMode(next) {
      mode = next;
      for (const fn of [...modeListeners]) fn(next);
    },
    setRtc(next) {
      rtc = next;
    },
  };
}

test('pollPathOf and withSince handle query strings cleanly', () => {
  assert.equal(pollPathOf('/status/events'), '/status');
  assert.equal(pollPathOf('/api/instances/events'), '/instances');
  assert.equal(pollPathOf('/history/folders/events?scope=projects&per=20'), '/history/folders?scope=projects&per=20');
  assert.equal(withSince('/api/status/events', 'abc123'), '/api/status/events?since=abc123');
  assert.equal(withSince('/api/history/folders/events?scope=projects&per=20', 'abc123'), '/api/history/folders/events?scope=projects&per=20&since=abc123');
  assert.equal(withSince('/api/status/events?since=old', 'new'), '/api/status/events?since=new');
});

test('snapshot dispatch via muxEventSource with X-LL-Device header and initial since', () => {
  const env = makeFakeDeps();
  const sub = createSubscriber(env.deps);
  const got = [];
  let opened = 0;

  const unsub = sub.subscribe(
    'devB',
    '/history/folders/events?scope=projects&per=20',
    (data, ver) => got.push({ data, ver }),
    { since: '0000000000000001', onOpen: () => (opened += 1) },
  );

  assert.equal(env.muxOpened.length, 1);
  assert.equal(env.nativeOpened.length, 0);
  assert.equal(env.muxOpened[0].url, '/api/history/folders/events?scope=projects&per=20&delta=1&since=0000000000000001');
  assert.deepEqual(env.muxOpened[0].opts, { headers: { 'X-LL-Device': 'devB' } });

  env.muxOpened[0].emitOpen();
  assert.equal(opened, 1);
  env.muxOpened[0].emitSnapshot('0000000000000002', { items: [{ workdir: '/tmp/a' }], persistent: true });
  assert.deepEqual(got, [{ data: { items: [{ workdir: '/tmp/a' }], persistent: true }, ver: '0000000000000002' }]);

  unsub();
  assert.equal(env.muxOpened[0].closed, true);
  assert.equal(sub.activeCount(), 0);
  sub.destroy();
});

test('native EventSource mode (rtcMode / fallback) passes __lldev query param', () => {
  const env = makeFakeDeps();
  env.setRtc(true);
  const sub = createSubscriber(env.deps);
  const got = [];

  const unsub = sub.subscribe('devC', '/status/events', (data, ver) => got.push({ data, ver }), { since: 'v0' });
  assert.equal(env.muxOpened.length, 0);
  assert.equal(env.nativeOpened.length, 1);
  assert.equal(env.nativeOpened[0].url, '/api/status/events?since=v0&__lldev=devC');
  assert.deepEqual(env.nativeOpened[0].opts, { withCredentials: true });

  env.nativeOpened[0].emitSnapshot('v1', { version: '1.0' });
  assert.deepEqual(got, [{ data: { version: '1.0' }, ver: 'v1' }]);

  unsub();
  assert.equal(env.nativeOpened[0].closed, true);
  sub.destroy();
});

test('since resume on reconnect carries latest snapshot version', async () => {
  const env = makeFakeDeps({ reconnectMs: 15 });
  const sub = createSubscriber(env.deps);
  const got = [];

  const unsub = sub.subscribe('devA', '/status/events', (d, v) => got.push([v, d]));
  assert.equal(env.muxOpened.length, 1);
  assert.equal(env.muxOpened[0].url, '/api/status/events');

  // 还没收到新版本就瞬断：留给 EventSource 自己重连，不新建流
  env.muxOpened[0].emitError({ closed: false });
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(env.muxOpened.length, 1);
  assert.equal(env.muxOpened[0].closed, false);

  // 收到快照 v1 后断线：关旧流并用 ?since=v1 重开
  env.muxOpened[0].emitOpen();
  env.muxOpened[0].emitSnapshot('ver1111111111111', { n: 1 });
  env.muxOpened[0].emitError({ closed: false });
  assert.equal(env.muxOpened[0].closed, true);

  await new Promise((r) => setTimeout(r, 35));
  assert.equal(env.muxOpened.length, 2);
  assert.equal(env.muxOpened[1].url, '/api/status/events?since=ver1111111111111');

  env.muxOpened[1].emitSnapshot('ver2222222222222', { n: 2 });
  assert.deepEqual(got, [
    ['ver1111111111111', { n: 1 }],
    ['ver2222222222222', { n: 2 }],
  ]);

  unsub();
  assert.equal(env.muxOpened[1].closed, true);
  sub.destroy();
});

test('ref-counting shares one stream across subscribers and closes only on last unsubscribe', async () => {
  const env = makeFakeDeps();
  const sub = createSubscriber(env.deps);
  const got1 = [];
  const got2 = [];
  const got3 = [];

  const u1 = sub.subscribe('devA', '/instances/events', (d, v) => got1.push([v, d]));
  const u2 = sub.subscribe('devA', '/instances/events', (d, v) => got2.push([v, d]));
  assert.equal(env.muxOpened.length, 1, '同一 (device, path) 只开一条流');
  assert.equal(sub.activeCount(), 1);

  env.muxOpened[0].emitOpen();
  env.muxOpened[0].emitSnapshot('v1', { items: [{ id: 'a' }] });
  assert.deepEqual(got1, [['v1', { items: [{ id: 'a' }] }]]);
  assert.deepEqual(got2, [['v1', { items: [{ id: 'a' }] }]]);

  // 后来者加入：不重开流，微任务立即补发最新快照
  const u3 = sub.subscribe('devA', '/instances/events', (d, v) => got3.push([v, d]));
  assert.equal(env.muxOpened.length, 1);
  await Promise.resolve();
  assert.deepEqual(got3, [['v1', { items: [{ id: 'a' }] }]]);

  // 取消前两个，流仍保持打开
  u1();
  u2();
  assert.equal(env.muxOpened[0].closed, false);
  env.muxOpened[0].emitSnapshot('v2', { items: [{ id: 'b' }] });
  assert.equal(got1.length, 1);
  assert.equal(got2.length, 1);
  assert.deepEqual(got3[1], ['v2', { items: [{ id: 'b' }] }]);

  // 最后一个取消才关闭流（重复调用幂等）
  u3();
  u3();
  assert.equal(env.muxOpened[0].closed, true);
  assert.equal(sub.activeCount(), 0);
  sub.destroy();
});

test('404/405 falls back to single-flight background polling with 8s timeout and never retries SSE on that device', async () => {
  let resolveSlow = null;
  let pollSeq = 0;
  const seenOpts = [];
  const env = makeFakeDeps({
    pollTimeoutMs: 8000,
    pollFetch: (dev, path, opts) => {
      pollSeq += 1;
      seenOpts.push({ dev, path, prio: opts.prio, deadline: opts.deadline, hasSignal: opts.signal instanceof AbortSignal });
      if (pollSeq === 1) {
        return new Promise((resolve) => {
          resolveSlow = () => resolve({ items: [{ id: 'from-poll-1' }] });
        });
      }
      return Promise.resolve({ items: [{ id: `from-poll-${pollSeq}` }] });
    },
  });
  const sub = createSubscriber(env.deps);
  const gotOld = [];

  const u1 = sub.subscribe('oldPC', '/instances/events', (d, v) => gotOld.push([v, d]), { pollMs: 20 });
  assert.equal(env.muxOpened.length, 1);
  assert.equal(sub.hasSseFallback('oldPC'), false);

  // 模拟旧客户端回 404
  env.muxOpened[0].emitError({ status: 404, closed: true });
  assert.equal(sub.hasSseFallback('oldPC'), true);
  assert.equal(env.muxOpened[0].closed, true);

  // 等待两个轮询周期，验证第 1 次未完成时单飞不会重入
  await new Promise((r) => setTimeout(r, 55));
  assert.equal(seenOpts.length, 1, '单飞：在途轮询未返回时不并发第二次');
  assert.equal(seenOpts[0].dev, 'oldPC');
  assert.equal(seenOpts[0].path, '/instances');
  assert.equal(seenOpts[0].prio, 'background');
  assert.equal(seenOpts[0].deadline, 8000);
  assert.equal(seenOpts[0].hasSignal, true);

  resolveSlow();
  await new Promise((r) => setTimeout(r, 35));
  assert.ok(gotOld.length >= 2, '返回后继续按间隔轮询');
  assert.deepEqual(gotOld[0], [null, { items: [{ id: 'from-poll-1' }] }]);

  // 同一台旧电脑再订别的路径：直接走轮询，不再尝试 SSE
  const u2 = sub.subscribe('oldPC', '/status/events', () => {}, { pollMs: 200 });
  assert.equal(env.muxOpened.length, 1, '已拉黑 SSE 的设备不再开新 SSE');

  // 其他新电脑不受影响，仍然走 SSE
  const u3 = sub.subscribe('newPC', '/status/events', () => {});
  assert.equal(env.muxOpened.length, 2);
  assert.equal(sub.hasSseFallback('newPC'), false);

  // 取消后停止轮询
  u1();
  u2();
  u3();
  const countAfterCancel = seenOpts.length;
  await new Promise((r) => setTimeout(r, 50));
  assert.equal(seenOpts.length, countAfterCancel, '取消后不再发轮询请求');
  sub.destroy();
});

test('native EventSource CLOSED probes the status: 404 falls back to polling and blacklists SSE for that device', async () => {
  const probed = [];
  const env = makeFakeDeps({ probeStatus: async (url) => (probed.push(url), 404) });
  env.setRtc(true);
  const sub = createSubscriber(env.deps);
  const got = [];

  const u1 = sub.subscribe('oldRtc', '/status/events', (d) => got.push(d), { pollMs: 100 });
  assert.equal(env.nativeOpened.length, 1);
  // 原生 EventSource 遇到非 200 时 readyState 变 2 且不带 status：先问清楚状态码
  env.nativeOpened[0].emitError({ closed: true });
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(probed, ['/api/status/events?__lldev=oldRtc']);
  assert.equal(sub.hasSseFallback('oldRtc'), true);

  await new Promise((r) => setTimeout(r, 20));
  assert.equal(env.pollCalls.length, 1);
  assert.equal(env.pollCalls[0].path, '/status');
  assert.equal(got.length, 1);

  u1();
  const u2 = sub.subscribe('oldRtc', '/instances/events', () => {}, { pollMs: 100 });
  assert.equal(env.nativeOpened.length, 1, '该设备之后不再尝试 EventSource');
  u2();
  sub.destroy();
});

test('HTTP fallback uses short snapshots in Next, cancels stale responses and returns to mux', async t => {
  const pending = [];
  const env = makeFakeDeps({
    preferHttpPolling: () => true,
    pollFetch: (dev, path, opts) => new Promise(resolve => pending.push({ dev, path, opts, resolve })),
  });
  const sub = createSubscriber(env.deps);
  t.after(() => sub.destroy());
  const got = [];
  sub.subscribe('devB', '/instances/events', (data, ver) => got.push([data, ver]));
  env.muxOpened[0].emitSnapshot('a', { items: [] });
  env.setMode('fallback');
  assert.equal(env.muxOpened[0].closed, true);
  assert.equal(env.nativeOpened.length, 0);
  assert.equal(pending[0].path, '/instances');
  assert.equal(pending[0].dev, 'devB');
  env.setMode('mux');
  assert.equal(pending[0].opts.signal.aborted, true);
  assert.equal(env.muxOpened[1].url, '/api/instances/events?delta=1&since=a');
  env.setMode('fallback');
  pending[0].resolve({ items: [{ id: 'old' }] });
  pending[1].resolve({ items: [{ id: 'new' }] });
  await Promise.resolve();
  assert.deepEqual(got, [[{ items: [] }, 'a'], [{ items: [{ id: 'new' }] }, null]]);
  env.setMode('mux');
  assert.equal(env.muxOpened[2].url, '/api/instances/events?delta=1');
  env.muxOpened[2].emitError({ status: 404, closed: true });
  env.setMode('fallback');
  env.setMode('mux');
  assert.equal(env.muxOpened.length, 3, 'old endpoints stay on their own fallback');
  assert.equal(sub.hasSseFallback('devB'), true);
  env.setRtc(true);
  sub.subscribe('devC', '/status/events', () => {});
  assert.equal(env.nativeOpened[0].url, '/api/status/events?__lldev=devC');
});

test('transport mode switch reopens active SSE stream with latest version', () => {
  const env = makeFakeDeps();
  const sub = createSubscriber(env.deps);
  const u = sub.subscribe('devB', '/status/events', () => {});
  assert.equal(env.muxOpened.length, 1);
  env.muxOpened[0].emitSnapshot('verA', { ok: 1 });

  // mux 降级为 fallback：自动切到原生 EventSource 并带 __lldev 与 ?since=verA
  env.setMode('fallback');
  assert.equal(env.muxOpened[0].closed, true);
  assert.equal(env.nativeOpened.length, 1);
  assert.equal(env.nativeOpened[0].url, '/api/status/events?since=verA&__lldev=devB');

  // mux 恢复：切回 muxEventSource
  env.nativeOpened[0].emitSnapshot('verB', { ok: 2 });
  env.setMode('mux');
  assert.equal(env.nativeOpened[0].closed, true);
  assert.equal(env.muxOpened.length, 2);
  assert.equal(env.muxOpened[1].url, '/api/status/events?since=verB');

  u();
  sub.destroy();
});

test('native EventSource CLOSED by a transient error (502) polls meanwhile and retries SSE later, without blacklisting', async () => {
  const env = makeFakeDeps({ probeStatus: async () => 502, sseRetryMs: 40 });
  env.setRtc(true);
  const sub = createSubscriber(env.deps);
  const u = sub.subscribe('devR', '/status/events', () => {}, { pollMs: 1000 });
  env.nativeOpened[0].emitError({ closed: true });
  await new Promise((r) => setTimeout(r, 5));
  assert.equal(sub.hasSseFallback('devR'), false, '暂时不行不拉黑');
  assert.equal(env.pollCalls.length, 1, '等的时候先轮询');
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(env.nativeOpened.length, 2, '过一会儿再试推送');
  u();
  sub.destroy();
});

test('instances replace rows, follow visible order and recover gaps without since', async () => {
  const env = makeFakeDeps();
  const sub = createSubscriber(env.deps);
  const got = [];
  sub.subscribe('pc', '/instances/events', (data, ver) => got.push([ver, data.items]), { since: 'cached' });
  const es = env.muxOpened[0];
  assert.equal(es.url, '/api/instances/events?delta=1&since=cached');
  const delta = (base, ver, items, order) => {
    for (const fn of es.listeners.get('delta')) fn({ type: 'delta', data: JSON.stringify({ base, ver, items, order }) });
  };
  es.emitSnapshot('a', { items: [{ id: '1', chat: {} }, { id: '2' }] });
  delta('a', 'b', [{ id: '1' }]);
  delta('b', 'c', [{ id: '3' }], ['3', '1']);
  assert.deepEqual(got, [
    ['a', [{ id: '1', chat: {} }, { id: '2' }]],
    ['b', [{ id: '1' }, { id: '2' }]],
    ['c', [{ id: '3' }, { id: '1' }]],
  ]);
  delta('stale', 'd', []);
  assert.equal(es.closed, true);
  await new Promise(resolve => setTimeout(resolve, 40));
  assert.equal(env.muxOpened[1].url, '/api/instances/events?delta=1');
  env.muxOpened[1].emitSnapshot('e', { items: [] });
  assert.deepEqual(got.slice(3), [['e', []]]);
  sub.destroy();
});

test('folders stream merges keyed deltas by workdir', () => {
  const env = makeFakeDeps();
  const sub = createSubscriber(env.deps);
  const got = [];
  sub.subscribe('pc', '/history/folders/events?scope=projects&per=20', (data, ver) => got.push([ver, data]));
  const es = env.muxOpened[0];
  assert.equal(es.url, '/api/history/folders/events?scope=projects&per=20&delta=1');
  es.emitSnapshot('f1', { items: [{ workdir: '/a', n: 1 }, { workdir: '/b', n: 2 }], persistent: true });
  for (const fn of es.listeners.get('delta')) {
    fn({ type: 'delta', data: JSON.stringify({ base: 'f1', ver: 'f2', items: [{ workdir: '/b', n: 3 }] }) });
  }
  assert.deepEqual(got, [
    ['f1', { items: [{ workdir: '/a', n: 1 }, { workdir: '/b', n: 2 }], persistent: true }],
    ['f2', { items: [{ workdir: '/a', n: 1 }, { workdir: '/b', n: 3 }], persistent: true }],
  ]);
  sub.destroy();
});

test('tabShare shares one upstream stream across leader and follower and fails over', async () => {
  const channels = [];
  class FakeBC {
    constructor(name) {
      this.name = name;
      this.onmessage = null;
      channels.push(this);
    }
    postMessage(data) {
      for (const ch of channels) {
        if (ch !== this && ch.name === this.name) ch.onmessage?.({ data });
      }
    }
    close() {
      const i = channels.indexOf(this);
      if (i !== -1) channels.splice(i, 1);
    }
  }
  let held = false;
  const waiters = [];
  const fakeLocks = {
    request(_name, optsOrCb, maybeCb) {
      const opts = typeof optsOrCb === 'function' ? {} : optsOrCb;
      const cb = typeof optsOrCb === 'function' ? optsOrCb : maybeCb;
      if (opts.ifAvailable && held) return Promise.resolve(cb(null));
      const acquire = () => {
        held = true;
        return Promise.resolve(cb({ name: _name })).finally(() => {
          held = false;
          const next = waiters.shift();
          if (next) next();
        });
      };
      if (!held) return acquire();
      return new Promise((resolve) => waiters.push(() => resolve(acquire())));
    },
  };

  const env1 = makeFakeDeps();
  const env2 = makeFakeDeps();
  const leader = createSubscriber({ ...env1.deps, tabShare: true, locks: fakeLocks, BroadcastChannelCtor: FakeBC });
  const follower = createSubscriber({ ...env2.deps, tabShare: true, locks: fakeLocks, BroadcastChannelCtor: FakeBC });
  await new Promise((r) => setTimeout(r, 10));

  const got1 = [];
  const got2 = [];
  leader.subscribe('pc', '/instances/events', (d, v) => got1.push([v, d.items]));
  follower.subscribe('pc', '/instances/events', (d, v) => got2.push([v, d.items]));

  assert.equal(env1.muxOpened.length, 1);
  assert.equal(env2.muxOpened.length, 0, 'follower must not open its own upstream stream');

  env1.muxOpened[0].emitSnapshot('v1', { items: [{ id: 'a' }] });
  assert.deepEqual(got1, [['v1', [{ id: 'a' }]]]);
  assert.deepEqual(got2, [['v1', [{ id: 'a' }]]]);

  leader.destroy();
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(env2.muxOpened.length, 1, 'follower takes over upstream stream on leader close');
  assert.equal(env2.muxOpened[0].url, '/api/instances/events?delta=1&since=v1');
  follower.destroy();
});
