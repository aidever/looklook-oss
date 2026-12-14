import test from 'node:test';
import assert from 'node:assert/strict';
import { idleDuration, idleSelection, idleSetting, idleSettingWasSaved } from './idle.js';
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


test('only offers day choices when a legacy computer reports days', () => {
  assert.deepEqual(idleSetting({ idle_stop_days: 0 }), {
    key: 'idle_stop_days', value: 0, step: 1440, presets: [0, 1, 3, 7, 14, 30], custom: false,
  });
  assert.equal(idleSetting({ idle_stop_days: 7 }).value, 7);
  assert.equal(idleSetting({ idle_stop_days: 1, idle_stop_minutes: 75 }).key, 'idle_stop_minutes');
  assert.equal(idleSetting({ idle_stop_days: 1, idle_stop_minutes: 75 }).value, 75);
  assert.equal(idleSetting({}), null);
});

test('an old server ignoring minutes is not a successful save', () => {
  assert.equal(idleSettingWasSaved({ idle_stop_minutes: 60 }, { idle_stop_days: 7 }), false);
  assert.equal(idleSettingWasSaved({ idle_stop_days: 0 }, { idle_stop_days: 7 }), false);
  assert.equal(idleSettingWasSaved({ idle_stop_days: 0 }, { idle_stop_days: 0 }), true);
  assert.equal(idleSettingWasSaved({ idle_stop_minutes: 75 }, { idle_stop_days: 1, idle_stop_minutes: 75 }), true);
  assert.equal(idleSettingWasSaved({ theme: 'mint' }, {}), true);
});
