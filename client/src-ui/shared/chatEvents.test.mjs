import assert from 'node:assert/strict';
import test from 'node:test';

import { chatDecoder, createEventBatcher } from './chatEvents.js';

function manualScheduler() {
  let pending = null;
  const schedule = (fn) => {
    pending = fn;
    return () => {
      if (pending === fn) pending = null;
    };
  };
  const flush = () => {
    const fn = pending;
    pending = null;
    fn?.();
  };
  return { schedule, flush, hasPending: () => pending !== null };
}

test('createEventBatcher: coalesces same-frame status bursts and flushes immediately on phase change', () => {
  const got = [];
  const { schedule, flush, hasPending } = manualScheduler();
  const batcher = createEventBatcher((type, data) => got.push({ type, data }), schedule);

  batcher.push('snapshot', { status: { phase: 'running', preview: '' }, items: [] });
  assert.equal(got.length, 1);
  assert.equal(got[0].type, 'snapshot');

  batcher.push('status', { phase: 'running', preview: 'a' });
  batcher.push('status', { phase: 'running', preview: 'ab' });
  batcher.push('status', { phase: 'running', preview: 'abc' });
  assert.equal(got.length, 1);
  assert.equal(hasPending(), true);

  flush();
  assert.equal(got.length, 2);
  assert.deepEqual(got[1], { type: 'status', data: { phase: 'running', preview: 'abc' } });

  // Phase change (running -> idle) flushes immediately without waiting for next frame
  batcher.push('status', { phase: 'idle', preview: '' });
  assert.equal(got.length, 3);
  assert.equal(got[2].data.phase, 'idle');
  assert.equal(hasPending(), false);
});

test('createEventBatcher: merges contiguous items frames and preserves order across barriers', () => {
  const got = [];
  const { schedule, flush } = manualScheduler();
  const batcher = createEventBatcher((type, data) => got.push({ type, data }), schedule);

  batcher.push('items', { start: 10, items: [{ key: 'a' }] });
  batcher.push('items', { start: 11, items: [{ key: 'b' }, { key: 'c' }] });
  batcher.push('status', { phase: 'running', preview: 'hi' });
  assert.equal(got.length, 0);

  // Structural reset barrier flushes buffered deltas first, then delivers reset
  batcher.push('reset');
  assert.equal(got.length, 3);
  assert.deepEqual(got[0], { type: 'items', data: { start: 10, items: [{ key: 'a' }, { key: 'b' }, { key: 'c' }] } });
  assert.deepEqual(got[1], { type: 'status', data: { phase: 'running', preview: 'hi' } });
  assert.deepEqual(got[2], { type: 'reset', data: undefined });

  // Non-contiguous items are kept separate
  batcher.push('items', { start: 20, items: [{ key: 'x' }] });
  batcher.push('items', { start: 25, items: [{ key: 'y' }] });
  flush();
  assert.equal(got.length, 5);
  assert.equal(got[3].data.start, 20);
  assert.equal(got[4].data.start, 25);
});

test('chat deltas reconstruct before batching and reset on recovery snapshots', () => {
  const decode = chatDecoder();
  const initial = { phase: 'running', preview: '你', cmd_output: 'abc', stop_turn: 't' };
  decode('snapshot', { status: initial });
  const patch = { seq: 1, set: {}, append: { preview: '好', cmd_output: 'd' }, remove: [] };
  const [, first] = decode('status_delta', patch);
  decode('items', { items: [{}] });
  const second = decode('status_delta', { seq: 2, set: { phase: 'idle', cmd_output: null }, append: { preview: '🌏' }, remove: ['stop_turn'] });
  assert.deepEqual(second, ['status', { phase: 'idle', preview: '你好🌏', cmd_output: null }]);
  assert.equal(first.cmd_output, 'abcd');
  assert.equal(initial.preview, '你');
  assert.throws(() => decode('status_delta', patch));
  decode('snapshot', { status: initial });
  assert.deepEqual(decode('status_delta', patch), ['status', first]);
  assert.deepEqual(decode('status', initial), ['status', initial]);
  decode('reset');
  assert.throws(() => decode('status_delta', patch));
});
