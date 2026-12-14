import test from 'node:test';
import assert from 'node:assert/strict';
import { signalOf, activityGroups } from './assistantActivity.js';

test('live state overrides old outcomes and a read turn is not proof of success', () => {
  assert.equal(signalOf({ state: 'working', signal: 'failed' }), 'working');
  assert.equal(signalOf({ state: 'waiting_for_user', signal: 'done' }), 'waiting');
  assert.equal(signalOf({ state: 'idle' }), 'inactive');
  assert.equal(signalOf({ state: 'turn_finished' }), 'inactive');
  assert.equal(signalOf({ state: 'idle', signal: 'failed' }), 'failed');
});

test('only confirmed completions appear in bulk clear, newest first', () => {
  const tasks = ['done', 'quiet', 'interrupted', 'quota', 'failed', 'done'].map((signal, i) => ({
    session: String(i), signal, state: ['quiet','quota'].includes(signal) ? 'working' : 'idle', since: i,
  }));
  const { done, review } = activityGroups(tasks);
  assert.deepEqual(done.map(x => x.session), ['5', '0']);
  assert.deepEqual(review.map(x => x.session), ['4', '3', '2', '1']);
  assert.equal(tasks[0].session, '0');
});

test('multi-term search across fields preserves pending questions oldest first', () => {
  const tasks = [
    { session: 'a', state: 'waiting_for_user', since: 50 },
    { session: 'b', state: 'waiting_for_user', since: 10 },
    { session: 'c', state: 'working', project: '/Shop', doing: '签名' },
    { session: 'd', state: 'working', project: '/Shop' },
  ];
  const result = activityGroups(tasks, '  签名  shop ');
  assert.deepEqual(result.waiting.map(x => x.session), ['b', 'a']);
  assert.deepEqual(result.working.map(x => x.session), ['c']);
});
