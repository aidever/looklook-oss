import test from 'node:test';
import assert from 'node:assert/strict';
import { consistentUsageOffset, hasCostValue, loadUsageWindow, matchesUsage, metricRank, priceCoverage, sessionList, usageWindowState } from './usageInsights.js';

test('never turn unknown price into free, but keep measured $0', () => {
  assert.equal(priceCoverage({requests: 5, priced_requests: 2}), 'partial');
  for (const s of [{cost: 0, requests: 3}, {cost: 0, requests: 3, priced_requests: 0}]) assert.equal(hasCostValue(s), false);
  assert.equal(hasCostValue({cost: 0, requests: 3, priced_requests: 3}), true);
  assert.equal(hasCostValue({cost: 0, requests: 0}), true);
});
test('metric re-ranking is deterministic and does not mutate the report', () => {
  const a = {key: 'a', raw: {cost: 0, tokens: 1000, requests: 1, priced_requests: 0}};
  const b = {key: 'b', raw: {cost: 1, tokens: 30, requests: 1, priced_requests: 1}};
  const rows = [a,b];
  assert.deepEqual(metricRank(rows, 'cost'), [b,a]);
  assert.deepEqual(metricRank(rows, 'tokens'), [a,b]);
  assert.deepEqual(rows, [a,b]);
});
test('truncated legacy rankings never masquerade as global token leaders', () => {
  assert.equal(sessionList({sessions:[1], session_count:2}, 'tokens').restricted, true);
  assert.deepEqual(sessionList({sessions:[1], sessions_by_tokens:[2], session_count:2}, 'tokens'), {rows:[2], restricted:false});
});
test('local search matches all terms without dropping Unicode', () => {
  assert.equal(matchesUsage({search:'修登录 Claude /work/app'}, 'claude 修登录'), true);
  assert.equal(matchesUsage({search:'修登录 Claude /work/app'}, 'claude 不存在'), false);
});

test('failed day drill-down does not block a return to its original range', async () => {
  const monthKey = 'days=30&tz=480';
  const dayKey = `${monthKey}&date=2026-12-17`;
  const month = { ready: true, total: { tokens: 500 } };
  const prior = await loadUsageWindow(monthKey, async () => month);
  assert.deepEqual(usageWindowState(prior, dayKey, false), { pending: true, report: null, error: null });

  const failure = new Error('Temporary network error');
  const failed = await loadUsageWindow(dayKey, async () => { throw failure; });
  assert.deepEqual(usageWindowState(failed, dayKey, false), { pending: false, report: null, error: failure });
  assert.deepEqual(usageWindowState(failed, monthKey, false), { pending: true, report: null, error: null });
  const back = await loadUsageWindow(monthKey, async () => month);
  assert.deepEqual(usageWindowState(back, monthKey, false), { pending: false, report: month, error: null });
});

test('a retry clears only the current error and requires a fresh response', async () => {
  const key = 'days=30&tz=480&date=2026-12-17';
  const failed = await loadUsageWindow(key, async () => { throw new Error('Timeout'); });
  assert.deepEqual(usageWindowState(failed, key, true), { pending: true, report: null, error: null });
  const recovered = { ready: true, total: { tokens: 42 } };
  const retried = await loadUsageWindow(key, async () => recovered);
  assert.deepEqual(usageWindowState(retried, key, false), { pending: false, report: recovered, error: null });
});

test('a DST transition hidden between matching end offsets never certifies local-hour comparisons', () => {
  const d = 86400;
  assert.equal(consistentUsageOffset(0, 180*d, 60, s => s > 15*d && s < 150*d ? 120 : 60), false);
  assert.equal(consistentUsageOffset(0, 2*d, 330, () => 330), true);
  assert.equal(consistentUsageOffset(0, 2*d, 330, s => s >= 2*d-10 ? 270 : 330), false);
  assert.equal(consistentUsageOffset(0, Infinity, 0), false);
});

test('request ranking selects its own shortlist and discloses truncated legacy data', () => {
  const data = { sessions: [1], sessions_by_requests: [2], session_count: 3 };
  assert.deepEqual(sessionList(data, 'requests'), { rows: [2], restricted: false });
  delete data.sessions_by_requests;
  assert.deepEqual(sessionList(data, 'requests'), { rows: [1], restricted: true });
});
