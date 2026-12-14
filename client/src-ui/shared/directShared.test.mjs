import assert from 'node:assert/strict';
import { test } from 'node:test';
import { platform } from './platform.js';

async function setup(items) {
  globalThis.window = new EventTarget();
  let cache = JSON.stringify(items);
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
    getItem: () => cache,
    setItem: (_, v) => { cache = v; },
  } });
  return import('./directShared.js?' + Math.random());
}

const local = { id: 'd-old', url: 'https://old.example', remark: 'old' };
const pc = { id: '1', url: 'https://pc.example', remark: 'pc' };

test('full cloud retains local entries and retries after a slot opens', async () => {
  const d = await setup([local]);
  const items = Array.from({ length: 20 }, (_, i) => ({ id: String(i+1), url: 'https://pc' + i + '.example' }));
  platform.get = async () => ({ items });
  platform.post = async (_, x) => ({ ...x, id: '99' });
  await d.syncDirectShared(true);
  assert.deepEqual(JSON.parse(localStorage.getItem('ll.shared.direct')).at(-1), local);
  items.pop();
  await d.syncDirectShared(true, { force: true });
  assert.deepEqual(d.listDirect().at(-1), { ...local, id: '99' });
});

test('a late snapshot cannot overwrite add, rename or delete', async () => {
  const d = await setup([pc]);
  let resolve;
  platform.get = () => new Promise((r) => { resolve = r; });
  platform.post = async (_, x) => ({ ...x, id: '2' });
  platform.patch = async (_, x) => ({ ...pc, ...x });
  platform.del = async () => {};
  const pending = d.syncDirectShared(true);
  await d.addDirectCloud(local.url, local.remark, true);
  await d.updateDirectCloud(pc.id, { remark: 'new' }, true);
  resolve({ items: [pc] });
  await pending;
  assert.deepEqual(d.listDirect(), [{ ...pc, remark: 'new' }, { ...local, id: '2' }]);
  const next = d.syncDirectShared(true, { force: true });
  await d.removeDirectCloud(pc.id, true);
  resolve({ items: [pc] });
  await next;
  assert.deepEqual(d.listDirect(), [{ ...local, id: '2' }]);
});

test('delete during migration targets the assigned cloud ID', async () => {
  const d = await setup([local]);
  let complete;
  let removed;
  platform.get = async () => ({ items: [] });
  platform.post = () => new Promise((resolve) => { complete = resolve; });
  platform.del = async (url) => { removed = url; };
  const sync = d.syncDirectShared(true);
  await Promise.resolve();
  const deletion = d.removeDirectCloud(local.id, true);
  complete({ ...local, id: '42' });
  await Promise.all([sync, deletion]);
  assert.equal(removed, '/shared-pcs/42');
  assert.deepEqual(d.listDirect(), []);
});
