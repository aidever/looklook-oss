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

import { focusState, focusTime, hasFocusAlert } from './sessionFilters.js';
import { focusSessions } from './sessionListDiscovery.js';

test('focus groups keep genuine unread results even when a background process continues or exits', () => {
  assert.equal(focusState({ ...done, running: false }), 'done');
  assert.equal(focusState({ ...done, chat: { ...done.chat, background: [{}] } }), 'done');
  assert.equal(focusState({ ...done, focus: {seen:true} }), 'idle');
  assert.equal(focusState({ ...pending, chat: { board: 'working', pending: 'permission' } }), 'attn');
  assert.equal(hasFocusAlert({ ...pending, focus:{seen:true} }),true);
  assert.equal(hasFocusAlert({ ...pending, focus:{until:10} }),false);
  assert.equal(hasFocusAlert({ ...error, focus:{seen:true} }),false);
  assert.equal(hasFocusAlert({ ...done, focus:{seen:true} }),false);
  assert.equal(focusState({ running:true, chat: {board:'working', phase:'idle'} }), 'working');
});

test('older questions surface first, snoozed work remains recoverable, and result order uses completion time', () => {
  const waiting = (id, since) => ({ ...pending, id, chat: {pending:'question', since} });
  const result = (id, ended_at) => ({ ...done, id, chat: { board:'ended', turn:{ended_at} } });
  const items = [waiting('new',40), waiting('old',10), result('first',15), result('last',25),
    { ...waiting('later',1), focus:{until:100} }, error, idle];
  const queue = focusSessions(items, {available:()=>true, stateOf:focusState, atOf:focusTime});
  assert.deepEqual(queue.review.map(r=>r.inst.id), ['old','new','error','last','first']);
  assert.deepEqual(queue.later.map(r=>r.inst.id), ['later']);
});

import { focusRoots } from './sessionFilters.js';

test('a visible super session represents its workers only on the same device and while their blockers surface', () => {
  const parent = { ...done, id:'master', super_session:true, super_open:2 };
  const worker = { ...pending, id:'child', super_parent:'master' };
  const roots = (filter = () => true, source = () => 'pc') => focusRoots([parent,worker],filter,source).map(i=>i.id);
  assert.equal(focusState(parent),'working');
  assert.deepEqual(roots(), ['master','child']);
  parent.super_blocked = 1;
  assert.equal(focusState(parent),'attn');
  assert.deepEqual(roots(), ['master']);
  assert.deepEqual(roots(i=>i.id!=='master'), ['child']);
  assert.deepEqual(roots(undefined,id=>id), ['master','child']);
});

test('a queued follow-up cannot erase an unseen result or mask a new question', () => {
  const chat = {board:'working', previous:[{outcome:'done',ended_at:10}]};
  const row = {id:'auto',running:true,chat};
  assert.equal(focusState(row),'done');
  assert.equal(focusState({...row,focus:{seen:true}}),'working');
  assert.equal(focusState({...row,chat:{...chat,pending:'permission'}}),'attn');
});
