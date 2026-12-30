import test from 'node:test';
import assert from 'node:assert/strict';
import { computeSpineHeights, computeTurnMetrics } from './chatNav.js';

test('computeTurnMetrics detects active turn, userAbove, and progress', () => {
  const turns = [
    { top: -900, bottom: -300, userBottom: -840 },
    { top: -280, bottom: 820, userBottom: -220 },
  ];
  const m = computeTurnMetrics(turns, 0, 600);
  assert.equal(m.activeIndex, 1);
  assert.equal(m.userAbove, true);
  assert.ok(m.progress > 25 && m.progress < 60, `unexpected progress ${m.progress}`);
});

test('computeTurnMetrics hides pill when user message is still visible', () => {
  const turns = [
    { top: 20, bottom: 500, userBottom: 72 },
  ];
  const m = computeTurnMetrics(turns, 0, 600);
  assert.equal(m.activeIndex, 0);
  assert.equal(m.userAbove, false);
});

test('computeSpineHeights scales proportionally within bounds', () => {
  const res = computeSpineHeights([100, 1000, 300], { budget: 180, min: 18, max: 72 });
  assert.equal(res.length, 3);
  assert.equal(res[0], 18);
  assert.equal(res[1], 72);
  assert.ok(res[2] > res[0] && res[2] < res[1]);
});
