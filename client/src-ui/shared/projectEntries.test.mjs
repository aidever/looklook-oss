import test from 'node:test';
import assert from 'node:assert/strict';

import { buildProjectEntries, dedupeInstancesById, mergeDeviceGroupItems, mergeDeviceGroupWithOwners, sidebarEntries, needsInstanceRefresh } from './projectEntries.js';

const helpers = {
  agents: ['claude', 'codex', 'agy'],
  isActive: (i) => Boolean(i.running || i.task_alive),
  dedupeByConv: (items) => items,
  sessionConv: (i) => {
    const c = i?.chat?.session_id ?? i?.conv_id;
    return c ? `${i.launch}:${c}` : null;
  },
  inputAt: (i) => Date.parse(i.input_at || i.created_at || '') || 0,
};

test('stopped codex session without history entry is kept visible in rest', () => {
  const stoppedUnwritten = {
    id: 'inst-1',
    launch: 'codex',
    running: false,
    task_alive: false,
    input_at: '2026-12-15T12:00:00Z',
  };
  const stoppedCovered = {
    id: 'inst-2',
    launch: 'codex',
    running: false,
    task_alive: false,
    conv_id: 'tid-2',
    input_at: '2026-12-15T11:00:00Z',
  };
  const convs = [
    { agent: 'codex', id: 'tid-2', instance_id: 'inst-2', updated_at: '2026-12-15T11:00:00Z' },
    { agent: 'codex', id: 'tid-other', instance_id: null, updated_at: '2026-12-15T10:00:00Z' },
  ];
  const p = { persistent: true, total: 2, items: [stoppedUnwritten, stoppedCovered], convs };

  const out = buildProjectEntries(p, convs, helpers);
  assert.deepEqual(out.rest.map((r) => r.key), ['inst-1', 'codex:tid-2', 'codex:tid-other']);
  assert.deepEqual(out.stopped.map((i) => i.id), ['inst-2']);
});

test('stopped codex session older than paginated conv window stays folded in stopped', () => {
  const oldStopped = {
    id: 'inst-old',
    launch: 'codex',
    running: false,
    task_alive: false,
    conv_id: 'tid-old',
    input_at: '2026-11-01T00:00:00Z',
  };
  const convs = [
    { agent: 'codex', id: 'tid-new', instance_id: null, updated_at: '2026-12-15T12:00:00Z' },
  ];
  const p = { persistent: true, total: 30, items: [oldStopped], convs };

  const out = buildProjectEntries(p, convs, helpers);
  assert.deepEqual(out.rest.map((r) => r.key), ['codex:tid-new']);
  assert.deepEqual(out.stopped.map((i) => i.id), ['inst-old']);
});

test('page boundaries do not count indexed chats again when stopped instances lose their thread IDs', () => {
  const old = { launch: 'codex', chat_ui: true, running: false, input_at: '2026-12-10T00:00:00Z' };
  const items = [
    { ...old, id: 'indexed' },
    { ...old, id: 'no-log' },
    { ...old, id: 'no-log-with-id', conv_id: 'aborted' },
    { ...old, id: 'terminal', chat_ui: false },
    { ...old, id: 'newer-than-snapshot', input_at: '2026-12-18T12:00:00Z' },
  ];
  const convs = [{ agent: 'codex', id: 'recent', updated_at: '2026-12-17T12:00:00Z' }];
  const p = { persistent: true, total: 2, items, unindexed: ['no-log', 'no-log-with-id'] };
  const out = buildProjectEntries(p, convs, helpers);
  assert.deepEqual(out.stopped.map(i => i.id), ['indexed']);
  assert.deepEqual(out.paged.map(r => r.key), ['indexed']);
  assert.deepEqual(out.rest.map(r => r.key), ['newer-than-snapshot', 'codex:recent', 'no-log', 'no-log-with-id', 'terminal']);
  assert.equal(out.count, 6);
  // Old clients have no manifest. Missing timestamps cannot establish a page boundary either.
  assert.deepEqual(buildProjectEntries({ ...p, unindexed: undefined }, convs, helpers).stopped.map(i => i.id), ['no-log-with-id']);
  assert.deepEqual(buildProjectEntries(p, [{ ...convs[0], updated_at: '' }], helpers).stopped, []);
  assert.deepEqual(buildProjectEntries({ ...p, persistent: false }, convs, helpers).stopped, []);
});

test('log writes cannot reorder bound sessions while their live snapshots are in flight', () => {
  const first = { agent: 'codex', id: 'a', instance_id: 'first', running: true, instance_input_at: '2026-12-20T01:23:00Z', updated_at: '2026-12-20T02:06:00Z' };
  const second = { ...first, id: 'b', instance_id: 'second', instance_input_at: '2026-12-20T01:22:00Z', updated_at: '2026-12-20T02:07:00Z' };
  const p = { persistent: true, total: 2, items: [] };
  const rows = convs => buildProjectEntries(p, convs, helpers).rest;
  const before = rows([second, first]);
  assert.deepEqual(before.map(r => r.conv.instance_id), ['first', 'second']);
  const later = rows([{ ...second, updated_at: '2026-12-20T02:08:00Z' }, first]);
  assert.deepEqual(later.map(r => r.at), before.map(r => r.at));
  assert.equal(rows([{ ...first, instance_id: null }])[0].at, Date.parse(first.updated_at));
  assert.equal(rows([{ ...first, instance_input_at: 'invalid' }])[0].at, Date.parse(first.updated_at));
  const items = [first, second].map(c => ({ id: c.instance_id, running: true, input_at: c.instance_input_at }));
  const after = buildProjectEntries({ ...p, items }, [second, first], helpers);
  assert.equal(after.rest.length, 0);
  assert.deepEqual(after.live.map(r => r.at), before.map(r => r.at));
});

test('a project shows recent bound chats even when the instance list is stale, then swaps in the live row only once', () => {
  const convs = [
    { agent: 'codex', id: 'new', instance_id: 'busy', running: true, updated_at: '2026-12-20T11:00:00Z' },
    { agent: 'codex', id: 'last', instance_id: 'ended', running: false, updated_at: '2026-12-19T10:00:00Z' },
    { agent: 'codex', id: 'external', live: true, updated_at: '2026-12-19T09:00:00Z' },
  ];
  const old = { launch: 'codex', running: false, input_at: '2026-12-16T00:00:00Z' };
  const p = { persistent: true, total: 3, convs, items: [{ ...old, id: 'old' }, { ...old, id: 'ended' }] };
  const list = () => {
    const { live, rest } = buildProjectEntries(p, convs, helpers);
    return sidebarEntries([...live, ...rest].map(r => ({ ...r, m: p })), { limit: 2 });
  };
  assert.equal(needsInstanceRefresh(p), true);
  const before = list();
  assert.deepEqual(before.shown.map(r => r.key), ['codex:new', 'codex:last']);
  assert.equal(before.hidden, 1);
  assert.deepEqual(before.history.map(r => r.key), ['codex:external']);
  p.items.push({ ...old, id: 'busy', running: true, input_at: '2026-12-20T09:00:00Z' });
  assert.equal(needsInstanceRefresh(p), false);
  const after = list();
  assert.deepEqual(after.shown.map(r => r.key), ['busy', 'codex:last']);
  assert.equal(after.hidden, before.hidden);
  assert.deepEqual(after.history.map(r => r.key), ['codex:external']);
  p.items[2].running = false;
  assert.equal(needsInstanceRefresh(p), true);
  assert.equal(needsInstanceRefresh({ ...p, offline: true }), false);
  assert.equal(needsInstanceRefresh({ ...p, convs: convs.slice(1) }), false);
});

test('a late page of stopped sessions does not change the preview, expansion count or project total', () => {
  // 74 transcripts, 65 bound, 11 instances without transcripts. Only the newest 20 transcripts are loaded.
  const convs = Array.from({ length: 74 }, (_, i) => ({
    agent: 'codex', id: 'c' + i, instance_id: i === 7 || i >= 66 ? null : 'i' + i,
    running: i < 2, updated_at: new Date(Date.UTC(2026, 11, 20) - i * 60000).toISOString(),
  }));
  const bound = convs.filter(c => c.instance_id).map(c => ({
    id: c.instance_id, launch: c.agent, running: c.running, chat_ui: true, input_at: c.updated_at,
  }));
  const extra = Array.from({ length: 11 }, (_, i) => ({
    id: 'x' + i, launch: 'codex', running: false, chat_ui: i < 7, input_at: '2026-12-10T02:00:00Z',
  }));
  const p = { persistent: true, total: convs.length, unindexed: extra.filter(i => i.chat_ui).map(i => i.id), convs: convs.slice(0, 20) };
  for (const items of [bound.slice(-41), bound.slice(-42), bound]) {
    const m = { ...p, items: [...items, ...extra] };
    const entries = buildProjectEntries(m, m.convs, helpers);
    const rows = [...entries.live, ...entries.rest].map(r => ({ ...r, m }));
    const preview = sidebarEntries(rows, { limit: 10 });
    assert.equal(entries.count, 85);
    assert.equal(preview.hidden, 20);
    assert.equal(preview.history.length, 1);
    assert.deepEqual(preview.shown.map(r => r.inst?.id ?? r.conv.instance_id), bound.slice(0, 10).map(i => i.id));
  }
});

test('sidebar folding keeps current and running sessions, remote history and explicit filters accessible', () => {
  const m = { device: 'online' };
  const old = { kind: 'inst', inst: { id: 'quiet' }, at: 80, m };
  const live = { kind: 'inst', inst: { id: 'busy', running: true }, at: 30, m };
  const open = { kind: 'conv', conv: { instance_id: 'current' }, at: 40, m };
  const running = { kind: 'conv', conv: { instance_id: 'running', running: true }, at: 20, m };
  const head = { kind: 'conv', conv: { instance_id: 'stopped', running: false }, at: 100, m };
  const offline = { kind: 'conv', conv: {}, at: 120, m: { offline: true } };
  const other = { kind: 'conv', conv: {}, at: 60, m };
  const rows = [old, open, live, running, head, offline, other];
  const opts = { limit: 1, currentId: 'current' };
  const collapsed = sidebarEntries(rows, opts);
  assert.deepEqual(collapsed.shown, [head, open, live, running]);
  assert.equal(collapsed.hidden, 1);
  assert.deepEqual(collapsed.history, [other, offline]);
  const expanded = sidebarEntries(rows, { ...opts, expanded: true });
  assert.deepEqual(expanded.shown, [head, old, open, live, running]);
  assert.equal(expanded.hidden, 0);
  assert.equal(expanded.canCollapse, true);
  const filtered = sidebarEntries(rows, { ...opts, filtering: true });
  assert.deepEqual(filtered.shown, [head, old, other, open, live, running, offline]);
  assert.deepEqual(filtered.history, []);
  assert.equal(filtered.hidden, 0);
  assert.equal(filtered.canCollapse, false);
  const onlyHistory = sidebarEntries([offline, other], { limit: 1 });
  assert.deepEqual(onlyHistory.shown, [other]);
  assert.equal(onlyHistory.hidden, 1);
  assert.deepEqual(onlyHistory.history, []);
});

test('dedupeInstancesById and buildProjectEntries collapse duplicate instance snapshots', () => {
  const idle = { id: 'agy-1', launch: 'agy', running: true, chat: { phase: 'idle', active_at: 1000 }, input_at: '2026-12-16T10:00:00Z' };
  const working = { id: 'agy-1', launch: 'agy', running: true, chat: { phase: 'running', active_at: 2000 }, input_at: '2026-12-16T10:00:00Z' };
  const stoppedA = { id: 'agy-2', launch: 'agy', running: false, task_alive: false, input_at: '2026-12-14T10:00:00Z' };
  const stoppedB = { id: 'agy-2', launch: 'agy', running: false, task_alive: false, input_at: '2026-12-14T10:00:00Z' };

  assert.deepEqual(dedupeInstancesById([idle, working, idle]), [working]);

  const out = buildProjectEntries({ persistent: true, total: 0, items: [idle, working, idle, stoppedA, stoppedB] }, [], helpers);
  assert.deepEqual(out.live.map((r) => [r.key, r.inst.chat.phase]), [['agy-1', 'running']]);
  assert.deepEqual(out.rest.map((r) => r.key), ['agy-2']);
});

test('mergeDeviceGroupItems deduplicates same instance returned by host and shared devices', () => {
  const hostInst = { id: 'inst-dup', launch: 'agy', running: true, chat: { phase: 'running', active_at: 2000 } };
  const sharedInst1 = { id: 'inst-dup', launch: 'agy', running: true, chat: { phase: 'idle', active_at: 1000 } };
  const sharedInst2 = { id: 'inst-dup', launch: 'agy', running: true, chat: { phase: 'idle', active_at: 1500 } };
  const otherInst = { id: 'inst-other', launch: 'claude', running: true, chat: { phase: 'idle', active_at: 1200 } };

  const merged = mergeDeviceGroupItems(
    [
      { id: 'x-shared-1', stale: false, items: [sharedInst1, otherInst] },
      { id: 'dev-host', stale: false, items: [hostInst] },
      { id: 'x-shared-2', stale: false, items: [sharedInst2] },
    ],
    new Set(['x-shared-1', 'x-shared-2']),
  );

  assert.deepEqual(merged, [hostInst, otherInst]);

  const withOwners = mergeDeviceGroupWithOwners(
    [
      { id: 'x-shared-1', stale: false, items: [sharedInst1, otherInst] },
      { id: 'dev-host', stale: false, items: [hostInst] },
      { id: 'x-shared-2', stale: false, items: [sharedInst2] },
    ],
    new Set(['x-shared-1', 'x-shared-2']),
  );
  assert.deepEqual(withOwners.items, [hostInst, otherInst]);
  assert.equal(withOwners.owners.get('inst-dup'), 'dev-host');
  assert.equal(withOwners.owners.get('inst-other'), 'x-shared-1');
});
