import test from 'node:test';
import assert from 'node:assert/strict';
import { changeSession, changeSessions } from './sessionArchive.js';

test('archive asks to stop only a confirmed running session, undo uses returned generation', async () => {
  const calls = [];
  const client = { post: (...args) => { calls.push(args); return { archived_at: 123 }; } };
  const { done } = await changeSessions([{ id: 'a' }, { id: 'b', task_alive: true }], 'archive', () => client);
  await changeSession(client, done[0], 'restore');
  assert.deepEqual(calls, [
    ['/instances/a/archive', { stop_running: false }],
    ['/instances/b/archive', { stop_running: true }],
    ['/instances/a/restore?archived_at=123'],
  ]);
});

test('partial failures are isolated and deletes match the state shown to the user', async () => {
  const paths = [];
  const { done, failed } = await changeSessions([{ id: 'a' }, { id: 'b', archived_at: 42 }], 'delete', i => ({
    del(path) { paths.push(path); if (i.id === 'a') throw Error('offline'); },
  }));
  assert.deepEqual(paths, ['/instances/a?archived_at=0', '/instances/b?archived_at=42']);
  assert.equal(done[0].id, 'b');
  assert.equal(failed[0].item.id, 'a');
});

test('leaving an account while a delete is pending stops the rest of the batch', async () => {
  const calls = [];
  let current = true;
  let finish;
  const pending = new Promise(resolve => { finish = resolve; });
  const batch = changeSessions([{ id: 'a' }, { id: 'b' }], 'delete', () => ({
    del(path) { calls.push(path); return pending; },
  }), () => current);
  current = false;
  finish();
  assert.deepEqual(await batch, { done: [{ id: 'a' }], failed: [] });
  assert.deepEqual(calls, ['/instances/a?archived_at=0']);
});

test('an incompatible response never falls back to deletion', async () => {
  await assert.rejects(changeSession({ post: () => ({}) }, { id: 'a' }, 'archive'), /timestamp/);
});
