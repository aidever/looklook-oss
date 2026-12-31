import test from 'node:test';
import assert from 'node:assert/strict';
import { computeSpineHeights, computeTurnMetrics, renderedTurns } from './chatNav.js';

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

test('navigation follows rendered messages even with an image, system event and projected reply', () => {
  const items = [
    { k: 'user', key: 'a', text: 'hello' },
    { k: 'user', key: 'b', text: '', images: 1 },
    { k: 'user', key: 'event', text: '<looklook-event type="turn_end">internal</looklook-event>' },
    { k: 'reply_message', role: 'user', key: 'reply', text: 'answer' },
    { k: 'user', key: 'c', text: 'last' },
  ];
  const nodes = ['a', 'b', 'reply', 'c', 'unrelated'].map(key => ({ dataset: { key } }));
  const turns = renderedTurns(items, nodes);
  assert.deepEqual(turns.map(t => t.text), ['hello', '', 'answer', 'last']);
  assert.equal(turns[1].node, nodes[1]);
  assert.equal(turns[3].node, nodes[3]);
});
