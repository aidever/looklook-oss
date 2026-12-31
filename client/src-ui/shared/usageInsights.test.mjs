import test from 'node:test';
import { mergeUsage } from './usageDevices.js';
import assert from 'node:assert/strict';
import { usageComparison, usageSpeedBars, consistentUsageOffset, hasCostValue, loadUsageWindow, matchesUsage, metricRank, priceCoverage, sessionList, usageWindowState } from './usageInsights.js';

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


const usageDay = '2026-12-19';
function usageSource(id, rows, stale = false) {
  return { id, name:id, stale, report:{
    ready:true, days:[{ date:usageDay }], hours:[{hour:0}], merge_rows:rows,
    accounts:[{ group:'a', name:'same', kind:'api' }], projects:[{group:'p', dir:'same'}],
  } };
}
function meterRow(origin, event, input=5, output=4, n=1, cost=1) {
  return [origin, origin, usageDay, 0, 29900000, 'claude', 'model', 'a', 'p',
    input,output,0,0,n,cost,false,output,1000,output,800,200,n,1,1,false,event,false];
}

test('merge overlap inside the same minute across forks without merging identical new charges', () => {
  const base = usageSource('A',[meterRow('base','shared')]);
  const fork = usageSource('B',[meterRow('fork',[['shared',5,4,0,0,1],['new',5,4,0,0,1]],10,8,2,2)]);
  const both = mergeUsage([fork, base]);
  assert.deepEqual(both, mergeUsage([base, fork]));
  assert.equal(both.mirrored,1);
  assert.equal(both.uncertain,0);
  assert.equal(both.total.tokens,18);
  assert.equal(both.total.requests,2);
  assert.equal(both.total.cost,2);
  assert.equal(both.total.output_tps,4);
  assert.equal(both.total.model_tps,5);
  assert.equal(both.total.timed_turns,1);
  assert.equal(both.projects.length,2);
  assert.equal(both.accounts.length,2);
  assert.equal(both.hours[0].tokens,18);
  assert.equal(mergeUsage([base,fork], {group:'dB', hour:0}).total.tokens,9);
  assert.equal(mergeUsage([base,fork], {group:'dB', hour:1}).total.tokens,0);
  assert.equal(mergeUsage([fork]).total.tokens,18);
});

test('merge keeps a complete streaming response over a stale partial and preserves missing price', () => {
  const partial = usageSource('A',[meterRow('original','request',1,2)],true);
  const final = usageSource('B',[meterRow('fork','request',1,8,1,null)]);
  const data = mergeUsage([partial,final]);
  assert.equal(data.total.output,8);
  assert.equal(data.total.requests,1);
  assert.equal(data.total.priced_requests,0);
  assert.equal(data.sourceStatus.find(s=>s.id==='A').stale,true);
});

test('merge legacy mirrors preserve local multiplicity, mark weak evidence and never count a missing device as zero', () => {
  const old = meterRow('base',null).slice(0,25);
  const a = usageSource('A',[old,old]);
  const b = usageSource('B',[old]);
  const current = usageSource('C',[meterRow('base','id')]);
  const malformed = usageSource('bad',[meterRow('s',[['id',-5,4,0,0,1]])]);
  const data = mergeUsage([a,b,current,{id:'missing'},malformed]);
  assert.equal(data.mirrored,2);
  assert.equal(data.total.requests,2);
  assert.equal(data.uncertain,1);
  assert.equal(data.devices.length,3);
  assert.equal(data.sourceStatus.filter(x=>!x.ok).length,2);
  assert.equal(mergeUsage([{id:'missing'}]).ready,false);
});


test('damaged or mismatched calendars cannot displace a live UTC-aligned usage report', () => {
  const live = usageSource('B', [meterRow('base','first')]);
  const stale = usageSource('A', [meterRow('base','other')], true);
  stale.report.days[0].date = stale.report.merge_rows[0][2] = '2026-12-18';
  const broken = usageSource('C', [meterRow('base','oops')]);
  broken.report.days[0] = null;
  const merged = mergeUsage([broken,stale,live]);
  assert.equal(merged.total.requests,1);
  assert.equal(merged.days[0].date, usageDay);
  assert.deepEqual(merged.sourceStatus.filter(x=>x.ok).map(x=>x.id),['B']);
});

test('usage comparisons use matched hours and only the selected metric', () => {
  const change = {
    unit: 'completed_hours', previous_from: 0, until: 3600,
    tokens: {status: 'ready', previous: 100, current: 150},
    cost: {status: 'ready', previous: 40, current: 30, delta: -10},
  };
  const tz = -new Date(0).getTimezoneOffset();
  assert.equal(usageComparison(change, 'tokens', tz).percent, 50);
  assert.equal(usageComparison(change, 'cost', tz).percent, -25);
  assert.equal(usageComparison(change, 'requests', tz), null);
  assert.equal(usageComparison(change, 'tokens', tz + 60).percent, null);
  assert.equal(usageComparison({...change, unit: 'days'}, 'cost', tz), null);
  for (const patch of [{previous: 0}, {status: 'partial_pricing'}, {status: 'no_baseline'}, {status: 'no_completed_hour'}]) {
    const result = usageComparison({...change, cost: {...change.cost, ...patch}}, 'cost', tz);
    assert.equal(result.percent, null);
  }
});

test('account bars compare full turns even when model-only timings exist for one account', () => {
  const rows = [{model_tps:20,output_tps:5}, {output_tps:10}, {model_tps:8}];
  assert.deepEqual(usageSpeedBars(rows).map(x => x.width), [50, 100, 0]);
});
