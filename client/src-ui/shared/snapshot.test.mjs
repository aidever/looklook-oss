import assert from 'node:assert/strict';
import test from 'node:test';

import { createStateCache, MAX_CACHE_BYTES } from './snapshot.js';

function createMemoryStorage() {
  const map = new Map();
  return {
    map,
    get length() {
      return map.size;
    },
    key(i) {
      return [...map.keys()][i] ?? null;
    },
    getItem(k) {
      return map.has(k) ? map.get(k) : null;
    },
    setItem(k, v) {
      map.set(k, String(v));
    },
    removeItem(k) {
      map.delete(k);
    },
  };
}

test('per-device cache stores {ver, at, data} in memory and localStorage under device-scoped keys', () => {
  let clock = 1000;
  const st = createMemoryStorage();
  const c1 = createStateCache({ storage: st, now: () => clock });

  assert.equal(c1.write('status', 'devA', { version: '1.2', account: { logged_in: true } }, 'v1'), true);
  assert.equal(c1.write('instances', 'devA', [{ id: 's1' }], 'v2'), true);
  assert.equal(c1.write('folders', 'devB', { items: [{ workdir: '/p' }], persistent: true }, 'v3'), true);

  // key 带电脑 id
  const statusKey = c1.storageKey('status', 'devA');
  assert.ok(statusKey.includes('devA'));
  assert.ok(st.getItem(statusKey));
  const raw = JSON.parse(st.getItem(statusKey));
  assert.deepEqual(raw, { ver: 'v1', at: 1000, data: { version: '1.2', account: { logged_in: true } } });

  // 新的缓存实例可从 localStorage 读出，且不同电脑互相隔离
  const c2 = createStateCache({ storage: st, now: () => clock });
  assert.deepEqual(c2.read('status', 'devA'), { ver: 'v1', at: 1000, data: { version: '1.2', account: { logged_in: true } } });
  assert.equal(c2.read('status', 'devB'), null);
  assert.deepEqual(c2.read('instances', 'devA')?.data, [{ id: 's1' }]);
  assert.equal(c2.read('instances', 'devA')?.ver, 'v2');
  assert.deepEqual(c2.read('folders', 'devB')?.data, { items: [{ workdir: '/p' }], persistent: true });

  // 普通 GET 刷新（不传 ver）且内容不变时保留旧 ver；内容变了则清掉旧 ver
  clock = 2000;
  c2.write('status', 'devA', { version: '1.2', account: { logged_in: true } });
  assert.equal(c2.read('status', 'devA')?.ver, 'v1');
  c2.write('status', 'devA', { version: '1.3', account: { logged_in: true } });
  assert.equal(c2.read('status', 'devA')?.ver, null);
});

test('entries exceeding 512 KB cap are not stored and clear previous persisted value', () => {
  const st = createMemoryStorage();
  const c = createStateCache({ storage: st });

  assert.equal(MAX_CACHE_BYTES, 512 * 1024);
  assert.equal(c.write('instances', 'devBig', [{ id: 'small' }], 'v1'), true);
  assert.ok(st.getItem(c.storageKey('instances', 'devBig')));

  // 构造超过 512 KB 的条目
  const huge = [{ id: 'x', note: 'a'.repeat(520 * 1024) }];
  assert.equal(c.write('instances', 'devBig', huge, 'v2'), false);
  assert.equal(st.getItem(c.storageKey('instances', 'devBig')), null, '超过 512 KB 不存 localStorage 且清理旧条目');
  assert.equal(c.read('instances', 'devBig'), null, '超过 512 KB 不存内存');

  // UTF-8 多字节字符按字节长度判上限
  const cjk = createStateCache({ storage: st, maxBytes: 100 });
  assert.equal(cjk.write('status', 'devCjk', { text: '中'.repeat(40) }, 'v1'), false);
});

test('corrupt JSON, invalid shapes, and expired entries return null safely', () => {
  let clock = 10_000;
  const st = createMemoryStorage();
  const c = createStateCache({ storage: st, maxAge: 1000, now: () => clock });

  // 坏 JSON
  st.setItem(c.storageKey('status', 'bad1'), '{not valid json');
  assert.equal(c.read('status', 'bad1'), null);

  // 缺少有效 at / data 类型不对
  st.setItem(c.storageKey('instances', 'bad2'), JSON.stringify({ ver: 'v1', at: clock, data: { notArray: true } }));
  assert.equal(c.read('instances', 'bad2'), null);

  st.setItem(c.storageKey('folders', 'bad3'), JSON.stringify({ ver: 'v1', at: 'NaN', data: { items: [] } }));
  assert.equal(c.read('folders', 'bad3'), null);

  // 过期数据
  c.write('status', 'exp1', { ok: true }, 'v1');
  assert.ok(c.read('status', 'exp1'));
  clock += 1000;
  assert.equal(c.read('status', 'exp1'), null);
});

test('localStorage throwing errors never breaks reads or writes and keeps memory cache working', () => {
  const brokenStorage = {
    get length() {
      throw new Error('SecurityError');
    },
    key() {
      throw new Error('SecurityError');
    },
    getItem() {
      throw new Error('SecurityError');
    },
    setItem() {
      throw new Error('QuotaExceededError');
    },
    removeItem() {
      throw new Error('SecurityError');
    },
  };

  const c = createStateCache({ storage: brokenStorage });
  assert.equal(c.read('status', 'dev1'), null);
  assert.equal(c.write('status', 'dev1', { ok: 1 }, 'v1'), true);
  assert.deepEqual(c.read('status', 'dev1')?.data, { ok: 1 });
  assert.equal(c.read('status', 'dev1')?.ver, 'v1');
  assert.doesNotThrow(() => c.remove('status', 'dev1'));
  assert.equal(c.read('status', 'dev1'), null);
  assert.doesNotThrow(() => c.clear());
});

test('archiving evicts stale instances without dropping unrelated sessions', async () => {
  const { rememberInstances, forgetInstances, knownInstance, knownInstanceDevice, snapInstancesEntry, clearSnapshot } = await import('./snapshot.js');
  for (const dev of ['self', 'remote']) rememberInstances(dev, [{ id: 'archived' }, { id: 'keep' }], 'v1');
  assert.equal(knownInstanceDevice('keep'), 'remote');
  forgetInstances(new Set(['archived']), ['remote']);
  assert.equal(knownInstance('archived'), null);
  assert.equal(knownInstanceDevice('archived'), null);
  assert.equal(knownInstance('keep').id, 'keep');
  assert.equal(snapInstancesEntry('remote').ver, null);
  assert.deepEqual(snapInstancesEntry('self').data, [{ id: 'keep' }]);
  rememberInstances('devB', [{ id: 'only-b' }], 'v1');
  assert.equal(knownInstanceDevice('only-b'), 'devB');
  clearSnapshot();
  assert.equal(knownInstanceDevice('only-b'), null);
});
