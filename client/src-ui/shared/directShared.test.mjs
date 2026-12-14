import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { test } from 'node:test';

// 同一组回归可从本机管理台或远程用户站入口运行。
const remote = process.env.LOOKLOOK_TEST_REMOTE === '1';
if (remote) globalThis.window = { top: { __llrtc: {} } };
const { platform } = await import('./platform.js');
const request = { ...platform };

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


// 通过真实 platform.js 和 HTTP 模拟结果，不把断线模拟成已经解析好的业务错误。
async function deleteFixture(t, behavior) {
  const d = await setup([pc]);
  let exists = true;
  let drops = 0;
  const calls = [];
  const prefix = remote ? '/_ll/web' : '/api/platform';
  const srv = createServer((req, res) => {
    calls.push([req.method, req.url]);
    if (req.method === 'DELETE' && req.url === prefix + '/shared-pcs/1') {
      if (behavior === 'legacy') {
        res.writeHead(404).end();
      } else if (behavior === 'forbidden') {
        res.writeHead(403, { 'content-type': 'application/json' }).end(JSON.stringify({ error: { code: 'CSRF_FAILED' } }));
      } else if (behavior === 'recover' || behavior === 'committed' || (behavior === 'retry' && !drops) || behavior === 'unconfirmed' || behavior === 'offline') {
        if (behavior === 'recover' || behavior === 'committed') exists = false;
        drops++;
        req.socket.destroy();
      } else {
        exists = false;
        res.writeHead(204).end();
      }
    } else if (req.method === 'GET' && req.url === prefix + '/shared-pcs') {
      if (behavior === 'offline' || (behavior === 'recover' && calls.length === 2)) req.socket.destroy();
      else res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ items: exists ? [pc] : [] }));
    } else {
      res.writeHead(404).end();
    }
  });
  await new Promise((resolve) => srv.listen(0, '127.0.0.1', resolve));
  const fetch = globalThis.fetch;
  globalThis.fetch = (url, init) => fetch(new URL(url, 'http://127.0.0.1:' + srv.address().port), init);
  Object.assign(platform, request);
  t.after(async () => {
    globalThis.fetch = fetch;
    srv.closeAllConnections();
    await new Promise((resolve) => srv.close(resolve));
  });
  return { d, calls, prefix };
}

test('HTTP deletion: accepts 204 with no follow-up request', async (t) => {
  const { d, calls, prefix } = await deleteFixture(t, 'success');
  await d.removeDirectCloud(pc.id, true);
  assert.deepEqual(d.listDirect(), []);
  assert.deepEqual(calls, [['DELETE', prefix + '/shared-pcs/1']]);
});

test('HTTP deletion: after a dropped reply, confirms already removed without another DELETE', async (t) => {
  const { d, calls, prefix } = await deleteFixture(t, 'committed');
  await d.removeDirectCloud(pc.id, true);
  assert.deepEqual(JSON.parse(localStorage.getItem('ll.shared.direct')), []);
  assert.deepEqual(calls, [['DELETE', prefix + '/shared-pcs/1'], ['GET', prefix + '/shared-pcs']]);
});

test('HTTP deletion: only retries once when the account still lists that record', async (t) => {
  const { d, calls } = await deleteFixture(t, 'retry');
  await d.removeDirectCloud(pc.id, true);
  assert.deepEqual(d.listDirect(), []);
  assert.deepEqual(calls.map(([m]) => m), ['DELETE', 'GET', 'DELETE']);
});

test('HTTP deletion: cannot confirm after retry, keeping the record with a specific error', async (t) => {
  const { d, calls } = await deleteFixture(t, 'unconfirmed');
  await assert.rejects(d.removeDirectCloud(pc.id, true), { code: 'SHARED_PC_DELETE_UNCONFIRMED' });
  assert.deepEqual(d.listDirect(), [pc]);
  assert.deepEqual(calls.map(([m]) => m), ['DELETE', 'GET', 'DELETE', 'GET']);
});

test('HTTP deletion: permission errors stay intact and do not retry', async (t) => {
  const { d, calls } = await deleteFixture(t, 'forbidden');
  await assert.rejects(d.removeDirectCloud(pc.id, true), { status: 403, code: 'CSRF_FAILED' });
  assert.deepEqual(d.listDirect(), [pc]);
  assert.deepEqual(calls.map(([m]) => m), ['DELETE']);
});


test('HTTP deletion: all reads fail, leaving cache intact without a blind retry', async (t) => {
  const { d, calls } = await deleteFixture(t, 'offline');
  await assert.rejects(d.removeDirectCloud(pc.id, true), { code: 'SHARED_PC_DELETE_UNCONFIRMED' });
  assert.deepEqual(d.listDirect(), [pc]);
  assert.deepEqual(calls.map(([m]) => m), ['DELETE', 'GET', 'GET', 'GET']);
});

test('HTTP deletion: keeps the previous 404 compatibility behavior', async (t) => {
  const { d, calls } = await deleteFixture(t, 'legacy');
  await d.removeDirectCloud(pc.id, true);
  assert.deepEqual(d.listDirect(), []);
  assert.deepEqual(calls.map(([m]) => m), ['DELETE']);
});

test('HTTP deletion: dropped reply and first read recover without a second delete', async (t) => {
  const { d, calls } = await deleteFixture(t, 'recover');
  await d.removeDirectCloud(pc.id, true);
  assert.deepEqual(calls.map(([m]) => m), ['DELETE', 'GET', 'GET']);
  assert.deepEqual(d.listDirect(), []);
  assert.deepEqual(JSON.parse(localStorage.getItem('ll.shared.direct')), []);
});
