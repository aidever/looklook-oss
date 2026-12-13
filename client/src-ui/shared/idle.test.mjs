import test from 'node:test';
import assert from 'node:assert/strict';
import { idleDuration, idleSelection } from './idle.js';
import { termTheme, TERM_THEMES } from './termTheme.js';

test('durations preserve never, hours, legacy days and custom minutes', () => {
  const t = (key, opts) => [key, opts?.count];
  assert.deepEqual(idleDuration(t, 0), ['idle.never', undefined]);
  assert.deepEqual(idleDuration(t, 60), ['idle.n_hours', 1]);
  assert.deepEqual(idleDuration(t, 30 * 1440), ['idle.n_days', 30]);
  assert.deepEqual(idleDuration(t, 75), ['idle.n_minutes', 75]);
});

test('bulk selection skips open, busy and protected sessions', () => {
  const rows = [{ id: 1 }, { id: 2, busy: true }, { id: 3, keep_running: true }, { id: 4 }];
  assert.deepEqual([...idleSelection(rows, [1])], [4]);
});

test('Mint is first and the fallback without replacing Tangerine', () => {
  assert.equal(Object.keys(TERM_THEMES)[0], 'mint');
  assert.equal(termTheme(undefined), TERM_THEMES.mint);
  assert.equal(termTheme('tangerine'), TERM_THEMES.tangerine);
});
