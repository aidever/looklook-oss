import test from 'node:test';
import assert from 'node:assert/strict';
import { setTimeout as delay } from 'node:timers/promises';
import { DownloadQueue, safeName } from './downloadQueue.js';

async function until(predicate) {
  for (let n = 0; n < 100; n++) {
    if (predicate()) return;
    await delay(5);
  }
  assert.fail('queue did not settle');
}

test('streamed bytes, unknown length, safe priority for encoded filenames', async () => {
  const q = new DownloadQueue();
  const item = q.add({ request: () => new Response(new Uint8Array([0, 128, 255]), {
    headers: { 'Content-Disposition': "attachment; filename=wrong; filename*=UTF-8''%2F%E6%B5%8B.zip" },
  }) });
  await until(() => item.state === 'ready');
  assert.equal(item.filename, '测.zip');
  assert.equal(item.total, null);
  assert.equal(item.received, 3);
  assert.deepEqual([...new Uint8Array(await item.file.arrayBuffer())], [0, 128, 255]);
  assert.equal(safeName('..\\..\\evil?.txt'), 'evil_.txt');
  q.remove(item);
  assert.equal(q.memory, 0);
  assert.equal(q.items.length, 0);
});

test('incomplete response never offered for export, single retry keeps the device and row', async () => {
  const q = new DownloadQueue();
  let calls = 0;
  const item = q.add({ filename: 'a', device: 'pc1', request: () =>
    new Response(++calls === 1 ? 'a' : 'ab', { headers: { 'content-length': '2' } }) });
  await until(() => item.state === 'failed');
  assert.equal(item.error.message, 'incomplete');
  assert.equal(item.file, undefined);
  assert.equal(q.memory, 0);
  q.retry(item);
  q.retry(item);
  await until(() => item.state === 'ready');
  assert.equal(await item.file.text(), 'ab');
  assert.equal(item.device, 'pc1');
  assert.equal(q.items.length, 1);
  assert.equal(calls, 2);
});

test('FIFO concurrency, queued and mid-stream cancellation release slots', async () => {
  const q = new DownloadQueue();
  const calls = [];
  const items = [1, 2, 3, 4, 5].map(n => q.add({ request: () => {
    calls.push(n);
    return new Response(n < 3 ? new ReadableStream({ start(c) { c.enqueue(new Uint8Array(2)); } }) : 'ok');
  } }));
  await until(() => q.memory === 4);
  assert.deepEqual(calls, [1, 2]);
  q.cancel(items[2]);
  q.cancel(items[0]);
  await until(() => items[4].state === 'ready');
  q.cancel(items[1]);
  await until(() => q.running === 0);
  assert.deepEqual(calls, [1, 2, 4, 5]);
  assert.deepEqual(items.map(x => x.state), ['cancelled', 'cancelled', 'cancelled', 'ready', 'ready']);
  assert.equal(q.memory, 4);
});

test('HTTP failures, redirects, disconnections and oversized fallback files do not become downloads', async () => {
  const q = new DownloadQueue();
  const items = [
    () => new Response('login', { status: 403 }),
    () => new Response('', { status: 206 }),
    () => { throw Error('offline'); },
    () => new Response('data', { headers: { 'content-length': String(100 * 1024 ** 2) } }),
  ].map(request => q.add({ request }));
  await until(() => q.running === 0);
  assert(items.every(x => x.state === 'failed' && !x.file));
  assert.equal(items.at(-1).error.message, 'limit');
  assert.equal(q.memory, 0);
});
