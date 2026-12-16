import test from 'node:test';
import assert from 'node:assert/strict';

import { buildProjectEntries } from './projectEntries.js';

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
