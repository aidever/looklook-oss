import test from 'node:test';
import assert from 'node:assert/strict';

import { buildProjectEntries, dedupeInstancesById, mergeDeviceGroupItems } from './projectEntries.js';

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
});
