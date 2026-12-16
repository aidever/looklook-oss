import assert from 'node:assert/strict';
import test from 'node:test';

import {
  buildCsv,
  buildLinePath,
  classifyMetricsResponse,
  compactRate,
  computeSummary,
  fmtAmount,
  fmtPct,
  fmtRate,
  fmtUptimeZh,
  nearestIndex,
  niceCeiling,
  splitValue,
} from './statbeam.js';

test('fmtPct and fmtAmount format numbers like Statbeam', () => {
  assert.equal(fmtPct(0), '0.0%');
  assert.equal(fmtPct(0.45), '0.45%');
  assert.equal(fmtPct(12.34), '12.3%');
  assert.equal(fmtAmount(512), '512 B');
  assert.equal(fmtAmount(1536), '1.5 KiB');
  assert.equal(fmtRate(2048 * 1024), '2.0 MiB/s');
  assert.equal(compactRate('12.5 MiB/s'), '12.5\u2009M/s');
  assert.deepEqual(splitValue('12.3%'), ['12.3', '%']);
  assert.deepEqual(splitValue('2.0 MiB/s'), ['2.0', 'MiB/s']);
});

test('fmtUptimeZh formats days, hours, and minutes', () => {
  assert.equal(fmtUptimeZh(90061), '1 天 1 小时 1 分');
  assert.equal(fmtUptimeZh(3660), '1 小时 1 分');
});

test('niceCeiling and buildLinePath produce clean geometry', () => {
  assert.equal(niceCeiling(3.2), 4);
  assert.equal(niceCeiling(0.12), 0.15000000000000002);
  const path = buildLinePath([
    [0, 10],
    [10, 20],
  ]);
  assert.equal(path, 'M0,10C2.7,10,7.3,20,10,20');
});

test('nearestIndex, computeSummary, and buildCsv work on Statbeam series', () => {
  const data = {
    first: 1000,
    span: 900,
    latest: { ts: 1020 },
    peaks: { cpu: 80, net: 500 },
    series: [
      [1000, 1, 20, 50, 40, 100, 50, 10, 20],
      [1010, 2, 50, 55, 40, 200, 100, 20, 30],
      [1020, 1, 80, 60, 40, 300, 200, 30, 40],
    ],
  };
  assert.equal(nearestIndex(data.series, 1004), 0);
  assert.equal(nearestIndex(data.series, 1008), 1);
  assert.equal(nearestIndex(data.series, 1019), 2);

  const cpuSum = computeSummary(data, 'cpu');
  assert.equal(cpuSum.mean, 50); // (20*1 + 50*2 + 80*1) / 4
  assert.equal(cpuSum.peak, 80);

  const netSum = computeSummary(data, 'net');
  assert.equal(netSum.mean, 312.5); // (150*1 + 300*2 + 500*1) / 4
  assert.equal(netSum.peak, 500);

  const csv = buildCsv(data);
  const lines = csv.split('\r\n');
  assert.equal(lines.length, 4);
  assert.match(lines[0], /^UTC_start,samples,cpu_percent/);
  assert.match(lines[1], /^1970-01-01T00:16:40\.000Z,1,20,50,40,100,50,10,20$/);
});

test('classifyMetricsResponse distinguishes ready, warming, and legacy payloads', () => {
  assert.equal(classifyMetricsResponse({ ready: true, series: [] }), 'ready');
  assert.equal(classifyMetricsResponse({ ready: false, interval: 5 }), 'warming');
  assert.equal(classifyMetricsResponse({ now: { cpu: 10 }, series: [], step: 5 }), 'legacy');
  assert.equal(classifyMetricsResponse(null), 'warming');
});
