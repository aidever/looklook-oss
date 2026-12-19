import assert from 'node:assert/strict';
import test from 'node:test';
import { buildAttentionRows, matchesSessionStatus } from './sessionFilters.js';

const error = { id: 'error', error: 'exit 1' };
const pending = { id: 'pending', running: true, chat: { pending: {} } };
const done = { id: 'done', running: true, chat: { board: 'ended' } };
const failed = { id: 'failed', running: true, chat: { board: 'ended', turn: { outcome: 'failed' } } };
const idle = { id: 'idle', running: true };
const stopped = { id: 'stopped' };

test('attention includes failed stopped instances even when covered by history, once per id', () => {
  const m = { items: [error, pending, done, failed, idle, stopped], convs: [{ instance_id: error.id }] };
  const projects = [m, { items: [error] }, { offline: true, items: [{ ...error, id: 'offline' }] }];
  const { rows, count } = buildAttentionRows(projects, () => true, () => 0);
  assert.equal(count, 4);
  assert.equal(rows.size, 1);
  assert.deepEqual(rows.get(m).map(r => r.inst), [error, pending, done, failed]);
  assert.ok(rows.get(m).every(r => r.kind === 'inst' && r.m === m));
});

test('member and search constraints apply before counting and deduplication', () => {
  const m = { items: [pending, done] };
  const { rows, count } = buildAttentionRows([{ items: [pending] }, m], (i, project) => project === m && i === pending, () => 4);
  assert.equal(count, 1);
  assert.equal(rows.get(m)[0].at, 4);
  assert.equal(buildAttentionRows([m], () => false, () => 0).count, 0);
});

test('running includes paused live tasks but excludes stopped errors', () => {
  assert.equal(matchesSessionStatus({task_alive: true}, 'running'), true);
  assert.equal(matchesSessionStatus(error, 'running'), false);
  assert.equal(matchesSessionStatus(idle, 'running'), true);
});
