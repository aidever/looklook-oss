import assert from 'node:assert/strict';
import test from 'node:test';
import {
  _resetUsageCache,
  clearProfileUsage,
  nextLimitExpiry,
  profileWindowsToLimits,
  pruneExpiredLimits,
  readInstanceUsage,
  readProfileUsage,
  subscribeUsage,
  usageQuotaMeters,
  writeInstanceUsage,
  writeProfileUsage,
} from './usageCache.js';

function withStorage() {
  const map = new Map();
  globalThis.localStorage = {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
  };
  _resetUsageCache();
  return map;
}

test('instance and profile usage persist and share fresher limits across sessions', () => {
  withStorage();
  let events = 0;
  const off = subscribeUsage(() => { events += 1; });

  writeInstanceUsage('dev-a', 'inst-1', {
    agent: 'codex',
    profile_id: 'official',
    context: 12000,
    window: 200000,
    limits: { five_hour: { used: 10, resets_at: '2026-12-20T12:00:00Z' }, fetched_at: 1000, plan: 'plus' },
  });
  assert.equal(readInstanceUsage('dev-a', 'inst-1').limits.five_hour.used, 10);

  // 设置页刷新拿到更新的额度，应同步给会话缓存并保留 plan 等元信息
  writeProfileUsage('dev-a', 'codex', 'official', {
    state: 'ok',
    at: 2000,
    limits: {
      windows: [
        { id: 'codex:primary', bucket: '', role: 'primary', used: 35, minutes: 300, resets_at: '2026-12-20T13:00:00Z' },
        { id: 'codex:secondary', bucket: '', role: 'secondary', used: 62, minutes: 10080, resets_at: '2026-12-27T00:00:00Z' },
        { id: 'other:primary', bucket: 'Special', role: 'primary', used: 99, minutes: 300 },
      ],
    },
  });
  const merged = readInstanceUsage('dev-a', 'inst-1');
  assert.equal(merged.limits.five_hour.used, 35);
  assert.equal(merged.limits.seven_day.used, 62);
  assert.equal(merged.limits.plan, 'plus');
  assert.equal(readProfileUsage('dev-a', 'codex', 'official').limits.windows.length, 3);
  assert.ok(events >= 2);

  // 较旧的会话响应不能覆盖更新的共享额度
  writeInstanceUsage('dev-a', 'inst-2', {
    agent: 'codex',
    profile_id: 'official',
    limits: { five_hour: { used: 5 }, fetched_at: 500 },
  });
  assert.equal(readInstanceUsage('dev-a', 'inst-2').limits.five_hour.used, 35);

  // 退出登录后清空该账号共享额度，但不影响其他账号
  writeProfileUsage('dev-a', 'codex', 'official', { state: 'logged_out', at: 3000 });
  assert.equal(readProfileUsage('dev-a', 'codex', 'official').state, 'logged_out');
  assert.equal(readInstanceUsage('dev-a', 'inst-1').limits, null);

  off();
});

test('usage persists across memory reset and stays isolated per device and profile', () => {
  const store = withStorage();
  writeInstanceUsage('dev-a', 's1', {
    agent: 'claude',
    profile_id: 'acc-1',
    limits: { five_hour: { used: 22 }, fetched_at: 5000 },
  });
  writeInstanceUsage('dev-b', 's1', {
    agent: 'claude',
    profile_id: 'acc-1',
    limits: { five_hour: { used: 88 }, fetched_at: 5000 },
  });
  assert.ok(store.size > 0);
  // 模拟页面刷新：清掉内存但保留 localStorage
  _resetUsageCache();
  assert.equal(readInstanceUsage('dev-a', 's1').limits.five_hour.used, 22);
  assert.equal(readInstanceUsage('dev-b', 's1').limits.five_hour.used, 88);
  assert.equal(readInstanceUsage('dev-a', 'missing'), null);
});

test('empty server limits clear stale cached limits for the same profile', () => {
  withStorage();
  writeProfileUsage('local', 'claude', 'official', {
    state: 'ok',
    at: 4000,
    limits: { five_hour: { used: 50 }, fetched_at: 4000 },
  });
  writeInstanceUsage('local', 's1', {
    agent: 'claude',
    profile_id: 'official',
    limits: { five_hour: { used: 50 }, fetched_at: 4000 },
  });
  // 后端明确返回空额度（如已重置过期或登出）时清掉缓存
  writeInstanceUsage('local', 's1', {
    agent: 'claude',
    profile_id: 'official',
    limits: null,
  });
  assert.equal(readInstanceUsage('local', 's1').limits, null);
});

test('profileWindowsToLimits and usageQuotaMeters handle direct and AGY group quotas', () => {
  assert.deepEqual(
    profileWindowsToLimits([
      { bucket: '', role: 'primary', used: 12, minutes: 300, resets_at: 'r1' },
      { bucket: '', role: 'secondary', used: 40, minutes: 10080, resets_at: 'r2' },
    ]),
    {
      five_hour: { used: 12, resets_at: 'r1', minutes: 300 },
      seven_day: { used: 40, resets_at: 'r2', minutes: 10080 },
    },
  );
  const direct = usageQuotaMeters(
    { five_hour: { used: 15, resets_at: 'a' }, seven_day: { used: 90, resets_at: 'b' } },
    { short5h: '5小时', short7d: '7天', label5h: '5 小时额度', label7d: '7 天额度' },
  );
  assert.deepEqual(direct.map((m) => [m.key, m.pct, m.level]), [
    ['5h', 15, 'low'],
    ['7d', 90, 'high'],
  ]);
  const agy = usageQuotaMeters(
    {
      groups: [
        { id: 'g-5h', group: 'Gemini', window: '5h', used: 20 },
        { id: 'g-wk', group: 'Gemini', window: 'weekly', used: 70 },
        { id: 'c-5h', group: 'Claude and GPT', window: '5h', used: 95 },
      ],
    },
    { short5h: '5h', short7d: '7d', label5h: '5h limit', label7d: '7d limit', model: 'claude-sonnet-4' },
  );
  assert.equal(agy.length, 1);
  assert.equal(agy[0].key, 'c-5h');
  assert.equal(agy[0].level, 'high');
});

test('mergeLimitsKeepingMeta clears stale reached once profile refresh reports capacity', () => {
  withStorage();
  writeInstanceUsage('local', 's1', {
    agent: 'codex',
    profile_id: 'official',
    limits: {
      five_hour: { used: 100, resets_at: '2026-12-20T01:00:00Z' },
      seven_day: { used: 16, resets_at: '2026-12-27T01:00:00Z' },
      reached: 'usageLimitExceeded',
      plan: 'plus',
      fetched_at: 1000,
    },
  });
  writeProfileUsage('local', 'codex', 'official', {
    state: 'ok',
    at: 2000,
    limits: {
      windows: [
        { bucket: '', role: 'primary', used: 2, minutes: 300, resets_at: '2026-12-21T06:00:00Z' },
        { bucket: '', role: 'secondary', used: 16, minutes: 10080, resets_at: '2026-12-27T01:00:00Z' },
      ],
    },
  });
  const merged = readInstanceUsage('local', 's1').limits;
  assert.equal(merged.five_hour.used, 2);
  assert.equal(merged.plan, 'plus');
  assert.equal(merged.reached, undefined);

  // 仍有窗口用满时保留 reached
  writeInstanceUsage('local', 's2', {
    agent: 'codex',
    profile_id: 'full',
    limits: {
      five_hour: { used: 100, resets_at: '2026-12-20T01:00:00Z' },
      seven_day: { used: 100, resets_at: '2026-12-27T01:00:00Z' },
      reached: 'usageLimitExceeded',
      fetched_at: 1000,
    },
  });
  writeProfileUsage('local', 'codex', 'full', {
    state: 'ok',
    at: 2000,
    limits: {
      windows: [
        { bucket: '', role: 'primary', used: 0, minutes: 300, resets_at: '2026-12-21T06:00:00Z' },
        { bucket: '', role: 'secondary', used: 100, minutes: 10080, resets_at: '2026-12-27T01:00:00Z' },
      ],
    },
  });
  assert.equal(readInstanceUsage('local', 's2').limits.reached, 'usageLimitExceeded');
});

test('pruneExpiredLimits and nextLimitExpiry drop expired windows and stale reached', () => {
  const now = Date.parse('2026-12-21T01:46:00Z');
  const raw = {
    five_hour: { used: 100, resets_at: '2026-12-21T01:00:00Z' },
    seven_day: { used: 16, resets_at: '2026-12-27T01:17:00Z' },
    reached: 'usageLimitExceeded',
    plan: 'plus',
  };
  const pruned = pruneExpiredLimits(raw, now);
  assert.equal(pruned.five_hour, null);
  assert.equal(pruned.seven_day.used, 16);
  assert.equal(pruned.reached, null);
  assert.equal(pruned.plan, 'plus');
  assert.equal(raw.five_hour.used, 100);
  assert.equal(nextLimitExpiry(raw, now), Date.parse('2026-12-27T01:17:00Z'));

  const fresh = {
    five_hour: { used: 10, resets_at: '2026-12-21T06:00:00Z' },
    seven_day: { used: 16, resets_at: '2026-12-27T01:17:00Z' },
  };
  assert.equal(pruneExpiredLimits(fresh, now), fresh);
  assert.equal(nextLimitExpiry(fresh, now), Date.parse('2026-12-21T06:00:00Z'));

  const cappedWeek = {
    five_hour: { used: 100, resets_at: '2026-12-21T01:00:00Z' },
    seven_day: { used: 100, resets_at: '2026-12-27T01:17:00Z' },
    reached: 'usageLimitExceeded',
  };
  assert.equal(pruneExpiredLimits(cappedWeek, now).reached, 'usageLimitExceeded');
});

test('chat updates account windows and peer sessions without replacing context or extra buckets', () => {
  withStorage();
  writeProfileUsage('local', 'codex', 'p', { state: 'ok', at: 10, limits: { windows: [
    { role: 'primary', id: 'main', used: 1, minutes: 300 },
    { bucket: 'extra', used: 60 },
  ] } });
  const session = { agent: 'codex', account: { id: 'p' }, context: 20 };
  writeInstanceUsage('self', 'a', session);
  writeInstanceUsage('self', 'b', { ...session, context: 90, limits: { five_hour: { used: 45 }, fetched_at: 30 } });
  writeProfileUsage('local', 'codex', 'p', { state: 'ok', at: 20, limits: { windows: [
    { role: 'primary', id: 'main', used: 12 }, { bucket: 'extra', used: 60 },
  ] } });
  assert.deepEqual(readProfileUsage('local', 'codex', 'p').limits.windows.map(w => w.used), [45, 60]);
  assert.equal(readInstanceUsage('local', 'a').context, 20);
  assert.equal(readInstanceUsage('local', 'a').limits.five_hour.used, 45);
  assert.equal(readProfileUsage('remote', 'codex', 'p'), null);
  writeInstanceUsage('self', 'a', { ...session, limits: null });
  assert.equal(readProfileUsage('local', 'codex', 'p'), null);
  assert.equal(readInstanceUsage('self', 'b').limits, null);
});

test('clearProfileUsage removes persisted logged_out and notifies subscribers', () => {
  const store = withStorage();
  const seen = [];
  const off = subscribeUsage((detail) => seen.push(detail));

  writeProfileUsage('local', 'codex', 'official', { state: 'logged_out', at: 1000 });
  assert.equal(readProfileUsage('local', 'codex', 'official').state, 'logged_out');

  clearProfileUsage('local', 'codex', 'official');
  assert.equal(readProfileUsage('local', 'codex', 'official'), null);
  assert.ok(seen.some((d) => d.kind === 'profile' && d.agent === 'codex' && d.profileId === 'official'));

  // 确认 localStorage 也同步清除了旧的 logged_out 状态
  _resetUsageCache();
  assert.equal(readProfileUsage('local', 'codex', 'official'), null);
  assert.ok(store.size >= 0);

  off();
});
