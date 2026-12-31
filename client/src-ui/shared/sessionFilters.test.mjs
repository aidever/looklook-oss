import assert from 'node:assert/strict';
import test from 'node:test';
import { buildAttentionRows, focusRoots, focusState, focusTime, hasFocusAlert, matchesSessionStatus, sessionProgress, sessionSources } from './sessionFilters.js';
import { focusSessions } from './sessionListDiscovery.js';

const error = { id: 'error', error: 'exit 1' };
const pending = { id: 'pending', running: true, chat: { pending: {} } };
const done = { id: 'done', running: true, chat: { board: 'ended' } };
const failed = { id: 'failed', running: true, chat: { board: 'ended', turn: { outcome: 'failed' } } };
const idle = { id: 'idle', running: true };
const stopped = { id: 'stopped' };

test('only unresolved requests need attention, once per id', () => {
  const m = { items: [error, pending, done, failed, idle, stopped], convs: [{ instance_id: error.id }] };
  const projects = [m, { items: [pending] }, { offline: true, items: [{ ...pending, id: 'offline' }] }];
  const { rows, count } = buildAttentionRows(projects, () => true, () => 0);
  assert.equal(count, 1);
  assert.equal(rows.size, 1);
  assert.deepEqual(rows.get(m).map(r => r.inst), [pending]);
  assert.ok(rows.get(m).every(r => r.kind === 'inst' && r.m === m));
});

test('33 unread stopped results including a failure leave attention empty and stay available in progress', () => {
  const items = Array.from({ length: 33 }, (_, n) => ({
    ...(n ? done : failed), running: false, id: String(n), focus: { id: 'v'+n, seen: false },
  }));
  const working = { id: 'live', running: true, chat: { board: 'working' } };
  const progress = sessionProgress({ items: [...items, working], isFresh: () => true, offline: () => false, ownerOf: () => 'A' });
  assert.equal(progress.alerts.size, 0);
  assert.deepEqual(Object.keys(progress.counts), []);
  assert.equal(buildAttentionRows([{items}], () => true, () => 0).count, 0);
  const groups = focusSessions(progress.rows, { available: () => true, stateOf: focusState, atOf: focusTime });
  assert.equal(groups.review.length, 33);
  assert.equal(groups.working.length, 1);
  for (const i of [done, failed, error, working, {...pending, running:false}, {...pending, archived_at:1},
    {...pending, focus:{until:10}}, {...idle, chat:{previous:[{outcome:'failed'}]}}]) {
    assert.equal(matchesSessionStatus(i, 'attn'), false);
  }
});

test('badges and selectable rows use live requests on the chosen computer', () => {
  const parent = {id:'parent', super_session:true, super_blocked:1};
  const s = {
    multi:true, items:[parent, {...pending, super_parent:'parent'}, parent,
      {...pending,id:'other'}, {...pending,id:'offline'}, {...pending,id:'cached'}],
    ownerOf: id => id === 'other' ? 'B' : 'A', isFresh: id => id !== 'cached', offline: id => id === 'offline',
  };
  assert.deepEqual([...sessionProgress(s,'A').alerts], ['parent']);
  assert.deepEqual([...sessionProgress(s,'B').alerts], ['other']);
  assert.deepEqual([...sessionProgress(s).alerts], ['parent','other']);
  assert.deepEqual({...sessionProgress(s,'B').counts}, {A:1,B:1});
  assert.deepEqual(sessionProgress(s,'A').rows, [parent]);
  const checking = { ...s, checkingSource:id=>id==='other', isFresh:()=>false, offline:()=>true };
  assert.deepEqual([...sessionProgress(checking,'B').alerts],['other']);
  assert.deepEqual([...sessionProgress(checking,'A').alerts],[]);
  for (const chat of [{pending:'question'}, {pending:'permission'}, {pending:'plan'}, {phase:'tui'}, {board:'attn'}]) {
    assert.equal(hasFocusAlert({...idle, chat}), true);
  }
});

test('member and search constraints apply before counting and deduplication', () => {
  const m = { items: [pending, done] };
  const { rows, count } = buildAttentionRows([{ items: [pending] }, m], (i, project) => project === m && i === pending, () => 4);
  assert.equal(count, 1);
  assert.equal(rows.get(m)[0].at, 4);
  assert.equal(buildAttentionRows([m], () => false, () => 0).count, 0);
});

test('only affected sources become stale on reconnect, removal, route or account changes', () => {
  const a = {id:'A'}, b = {id:'B'}, share = {id:'X',shared:true,via:'B'};
  const actor = Symbol();
  const initial = sessionSources(new Map(),actor,[a,b,share],()=>true);
  assert.equal(sessionSources(initial,actor,[share,b,a],()=>true),initial);
  const lost = sessionSources(initial,actor,[a,b,share],id=>id==='A');
  const back = sessionSources(lost,actor,[a,b,share],()=>true);
  for (const key of ['B','X']) {
    assert.notEqual(lost.get(key), initial.get(key));
    assert.notEqual(back.get(key), initial.get(key));
    assert.notEqual(back.get(key), lost.get(key));
  }
  assert.equal(back.get('A'),initial.get('A'));
  const removed = sessionSources(back,actor,[a],()=>true);
  assert.equal(removed.get('A'),initial.get('A'));
  assert.equal(removed.has('B'),false);
  const again = sessionSources(removed,actor,[a,b,share],()=>true);
  assert.notEqual(again.get('B'),back.get('B'));
  const moved = sessionSources(again,actor,[a,b,{...share,via:'A'}],()=>true);
  assert.notEqual(moved.get('X'),again.get('X'));
  assert.equal(moved.get('B'),again.get('B'));
  const changed = sessionSources(moved,Symbol(),[a,b,share],()=>true);
  for (const key of changed.keys()) assert.notEqual(changed.get(key),moved.get(key));
});

test('running includes paused live tasks but excludes stopped errors', () => {
  assert.equal(matchesSessionStatus({task_alive: true}, 'running'), true);
  assert.equal(matchesSessionStatus(error, 'running'), false);
  assert.equal(matchesSessionStatus(idle, 'running'), true);
});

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

test('global progress retains previous results independently of an active request and a device filter', () => {
  const waiting = {...pending, id:'review', focus:{id:'q', previous:[
    {id:'r1', index:0}, {id:'r2',index:1,seen:true}, {id:'r3',index:2,until:123},
  ]}, chat:{...pending.chat, previous:[
    {ended_at:12, outcome:'failed',summary:'needs review'}, {ended_at:15}, {ended_at:18},
  ]}};
  const s = {multi:true, items:[waiting,done], ownerOf:id=>id==='review'?'A':'B', isFresh:()=>true, offline:()=>false};
  const all = sessionProgress(s);
  assert.equal(all.results,2);
  assert.equal(sessionProgress(s,'B').results,1);
  const groups = focusSessions(all.rows,{available:()=>true,stateOf:focusState,atOf:focusTime});
  assert.deepEqual(groups.review.map(x=>x.state),['attn','failed','done']);
  assert.equal(groups.review[1].inst.chat.turn.summary,'needs review');
  assert.equal(groups.review[1].inst.focus.id,'r1');
  assert.equal(groups.later[0].inst.focus.id,'r3');
  assert.deepEqual(groups.read.map(r=>r.inst.focus.id), ['r2']);
  assert.equal(waiting.focus.id,'q');
});
