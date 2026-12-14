import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { receiveZip, searchRoots, ZIP_MEMORY_LIMIT, ZipMemoryLimitError } from './transfers.js';

const hit = (path) => ({ path, name: path.split('/').pop() });

test('fast roots publish immediately; deterministic dedupe, order and size caps', async () => {
  const pending = [];
  const updates = [];
  const ops = { get: () => new Promise((resolve) => pending.push(resolve)) };
  const cancel = searchRoots(ops, ['/a', '/b', '/c', '/d', '/e', '/f', '/g'], 'foo', false, (v) => updates.push(v));
  try {
    assert.equal(pending.length, 6);
    pending[1]({ items: [hit('/b/afoo'), hit('/b/foo')] });
    await setImmediate();
    assert.equal(updates[0].loading, true);
    assert.equal(updates[0].items[0].path, '/b/foo');
    pending[0]({ items: [hit('/b/foo'), ...Array.from({ length: 201 }, (_, i) => hit('/a/barfoo' + i))] });
    for (const resolve of pending.slice(2)) resolve({ items: [] });
    await setImmediate();
    const end = updates.at(-1);
    assert.equal(end.loading, false);
    assert.equal(end.items[0].root, '/a');
    assert.equal(end.items[1].path, '/b/afoo');
    assert.equal(end.items.length, 200);
    assert.equal(end.truncated, true);
  } finally {
    cancel();
  }
});

test('abort invalidated search and suppress even late responses from transports that ignore abort', async () => {
  let req;
  const ops = { get: (url, { signal }) => new Promise((resolve) => { req = { url, signal, resolve }; }) };
  const updates = [];
  const cancel = searchRoots(ops, ['/a'], 'a&b', true, (v) => updates.push(v));
  assert.match(req.url, /root=%2Fa&q=a%26b&hidden=1$/);
  cancel();
  assert.ok(req.signal.aborted);
  req.resolve({ items: [hit('/a/foo')] });
  await setImmediate();
  assert.equal(updates.length, 0);
});

test('stalled search aborts pending roots and keeps partial results; all failures surface', async () => {
  let signal;
  const ops = { get: async (url, opts) => {
    signal = opts.signal;
    if (url.includes('%2Fa')) return { items: [hit('/a/foo')] };
    return new Promise(() => {});
  } };
  const end = await new Promise((resolve) => searchRoots(ops, ['/a', '/b'], 'foo', false, (r) => !r.loading && resolve(r), 10));
  assert.equal(signal.aborted, true);
  assert.equal(end.partial, 1);
  assert.equal(end.items.length, 1);
  const timeout = await new Promise((resolve) => searchRoots(ops, ['/b'], 'foo', false, resolve, 10));
  assert.equal(timeout.error.timedOut, true);
  const failed = await new Promise((resolve) => searchRoots({ get: async () => { throw { status: 404 }; } }, ['/b'], 'foo', false, resolve));
  assert.equal(failed.error.status, 404);
});

test('ZIP: count actual bytes, preserve contents, no guessed totals', async () => {
  for (const total of [4, null]) {
    const updates = [];
    const response = new Response('abcd', { headers: total ? { 'content-length': String(total) } : {} });
    const blob = await receiveZip(response, new AbortController().signal, (n, size) => updates.push([n, size]));
    assert.deepEqual(updates, [[0, total], [4, total]]);
    assert.equal(await blob.text(), 'abcd');
  }
});

test('ZIP: cancel the response stream even after headers, never save truncated bodies', async () => {
  const ctrl = new AbortController();
  let cancelled = false;
  const response = new Response(new ReadableStream({
    start(c) { c.enqueue(new Uint8Array([4])); },
    cancel() { cancelled = true; },
  }));
  const pending = receiveZip(response, ctrl.signal, (n) => { if (n) ctrl.abort(); });
  await assert.rejects(pending, { name: 'AbortError' });
  assert.equal(cancelled, true);
  const short = new Response('abc', { headers: { 'content-length': '4' } });
  await assert.rejects(receiveZip(short, new AbortController().signal, () => {}), /Incomplete ZIP/);
});

test('ZIP: reject excessive declared or actual size and cancel source, even without a reliable length', async () => {
  for (const headers of [
    { 'content-length': String(ZIP_MEMORY_LIMIT + 1) },
    {},
    { 'content-length': '1', 'content-encoding': 'gzip' },
  ]) {
    let cancelled = false;
    const response = new Response(new ReadableStream({
      start(c) {
        // Synthetic lengths avoid allocating a real 64 MiB archive.
        c.enqueue(new Uint8Array([1]));
        c.enqueue({ byteLength: ZIP_MEMORY_LIMIT });
      },
      cancel() { cancelled = true; },
    }), { headers });
    await assert.rejects(receiveZip(response, new AbortController().signal, () => {}), ZipMemoryLimitError);
    assert.equal(cancelled, true);
  }
  await assert.rejects(receiveZip(new Response(null), new AbortController().signal, () => {}), ZipMemoryLimitError);
});

test('ZIP: stream to chosen file with backpressure, commit only after validating all bytes', async () => {
  for (const result of ['valid', 'truncated', 'cancel', 'disk-full']) {
    const ctrl = new AbortController();
    const events = [];
    const handle = {
      createWritable: async () => ({
        async write(bytes) {
          events.push(bytes[0]);
          if (result === 'cancel') ctrl.abort();
          if (result === 'disk-full') throw new Error('disk-full');
          await setImmediate();
        },
        async close() { events.push('close'); },
        async abort() { events.push('abort'); },
      }),
    };
    const source = new ReadableStream({
      start(c) {
        c.enqueue(new Uint8Array([1]));
        c.enqueue(new Uint8Array([2]));
        c.close();
      },
    });
    const response = new Response(source, { headers: { 'content-length': result === 'truncated' ? String(ZIP_MEMORY_LIMIT + 1) : '2' } });
    const pending = receiveZip(response, ctrl.signal, () => {}, handle);
    if (result === 'valid') {
      assert.equal(await pending, null);
      assert.deepEqual(events, [1, 2, 'close']);
    } else {
      await assert.rejects(pending, result === 'cancel' ? { name: 'AbortError' } : result === 'disk-full' ? /disk-full/ : /Incomplete ZIP/);
      assert.deepEqual(events, result === 'truncated' ? [1, 2, 'abort'] : [1, 'abort']);
    }
  }
});
