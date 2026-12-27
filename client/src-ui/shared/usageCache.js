// 用量与额度共享缓存（内存 + localStorage）：
// - 刚进入会话、切换会话、刷新页面、切账号页签时先读缓存，立即展示最近一次拿到的用量；
// - 任意位置（对话页、侧栏用量页、上下文视图、设置页账号列表）拿到新结果都回写缓存并通知订阅者；
// - 按 (device, agent, profile_id) 隔离账号额度，按 (device, instance_id) 缓存单会话用量。

import { isLocalDevice } from './api.js';
import { parseInstant } from './time.js';

const INSTANCE_KEY = 'looklook.cache.chat-usage.v1';
const PROFILE_KEY = 'looklook.cache.profile-usage.v1';
const LIMITS_KEY = 'looklook.cache.profile-limits.v1';
const MAX_INSTANCES = 64;
const MAX_PROFILES = 32;

const instanceMem = new Map();
const profileMem = new Map();
const limitsMem = new Map();
const listeners = new Set();
let hydrated = false;

function storage() {
  try {
    return typeof localStorage !== 'undefined' ? localStorage : null;
  } catch {
    return null;
  }
}

function loadMap(key, target) {
  const ls = storage();
  if (!ls) return;
  try {
    const raw = ls.getItem(key);
    if (!raw) return;
    const obj = JSON.parse(raw);
    if (!obj || typeof obj !== 'object') return;
    for (const [k, v] of Object.entries(obj)) {
      if (v && typeof v === 'object') target.set(k, v);
    }
  } catch {
    /* 损坏或受限的本地存储忽略 */
  }
}

function saveMap(key, source, maxEntries) {
  while (source.size > maxEntries) {
    const oldest = source.keys().next().value;
    if (oldest === undefined) break;
    source.delete(oldest);
  }
  const ls = storage();
  if (!ls) return;
  try {
    const obj = {};
    for (const [k, v] of source) obj[k] = v;
    ls.setItem(key, JSON.stringify(obj));
  } catch {
    /* 隐私模式或空间已满时保留内存缓存 */
  }
}

function ensureHydrated() {
  if (hydrated) return;
  hydrated = true;
  loadMap(INSTANCE_KEY, instanceMem);
  loadMap(PROFILE_KEY, profileMem);
  loadMap(LIMITS_KEY, limitsMem);
}

function touchSet(map, key, value) {
  if (map.has(key)) map.delete(key);
  map.set(key, value);
}

function emit(detail) {
  for (const fn of listeners) {
    try {
      fn(detail);
    } catch {
      /* 单个订阅者异常不影响其他视图 */
    }
  }
}

export function usageDeviceKey(device) {
  return !device || isLocalDevice(device) ? 'local' : device;
}

const instanceKey = (device, id) => `${usageDeviceKey(device)}::${id}`;
const profileKey = (device, agent, profileId) => `${usageDeviceKey(device)}::${agent}::${profileId}`;

/** 订阅用量缓存变更，返回取消函数 */
export function subscribeUsage(listener) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** limits 里是否包含有效额度或余额数据 */
export function hasLimitData(limits) {
  if (!limits || typeof limits !== 'object') return false;
  return Boolean(
    (limits.five_hour && typeof limits.five_hour === 'object') ||
    (limits.seven_day && typeof limits.seven_day === 'object') ||
    (Array.isArray(limits.groups) && limits.groups.length > 0) ||
    (Array.isArray(limits.windows) && limits.windows.length > 0) ||
    (limits.extra && typeof limits.extra === 'object') ||
    (limits.credits && typeof limits.credits === 'object') ||
    typeof limits.reset_credits === 'number' ||
    (Array.isArray(limits.reset_cards) && limits.reset_cards.length > 0) ||
    (limits.today && typeof limits.today === 'object') ||
    typeof limits.plan === 'string',
  );
}

/** 提取 limits 的时间戳（ms），没有时退回 fallbackAt */
export function limitsTimestamp(limits, fallbackAt = 0) {
  const f = Number(limits?.fetched_at);
  if (Number.isFinite(f) && f > 0) return f;
  const a = Number(fallbackAt);
  return Number.isFinite(a) && a > 0 ? a : 0;
}

/** 将 Codex 设置页返回的主桶 `windows` 转为对话页使用的 `{ five_hour, seven_day }` */
export function profileWindowsToLimits(windows) {
  if (!Array.isArray(windows)) return null;
  let five = null;
  let seven = null;
  for (const w of windows) {
    if (!w || w.bucket || !Number.isFinite(w.used)) continue;
    const item = { used: w.used, resets_at: w.resets_at ?? null, minutes: w.minutes ?? null };
    const isShort = Number.isFinite(w.minutes) ? w.minutes <= 24 * 60 : w.role === 'primary';
    if (isShort) five = item;
    else seven = item;
  }
  if (!five && !seven) return null;
  return { five_hour: five, seven_day: seven };
}

function toChatLimits(data) {
  const raw = data?.limits;
  if (!raw || typeof raw !== 'object') return null;
  const at = Number(data?.at);
  if (Array.isArray(raw.windows)) {
    const converted = profileWindowsToLimits(raw.windows);
    if (!converted) return null;
    return { ...converted, ...(Number.isFinite(at) && at > 0 ? { fetched_at: at } : {}) };
  }
  if (!hasLimitData(raw)) return null;
  if (!(Number(raw.fetched_at) > 0) && Number.isFinite(at) && at > 0) {
    return { ...raw, fetched_at: at };
  }
  return raw;
}

function pickNewerLimits(a, b) {
  const ha = hasLimitData(a);
  const hb = hasLimitData(b);
  if (!ha && !hb) return a ?? b ?? null;
  if (ha && !hb) return a;
  if (!ha && hb) return b;
  const ta = limitsTimestamp(a);
  const tb = limitsTimestamp(b);
  if (ta > 0 && tb > 0) return tb >= ta ? b : a;
  return ta > 0 ? a : b;
}

/** 去掉已过 resets_at 的窗口；若有窗口过期且剩余窗口都未用满，同时清掉旧的 reached 标记 */
export function pruneExpiredLimits(limits, now = Date.now()) {
  if (!limits || typeof limits !== 'object') return limits;
  let pruned = false;
  let next = limits;
  for (const key of ['five_hour', 'seven_day']) {
    const at = limits[key]?.resets_at;
    const ms = at ? parseInstant(at) : NaN;
    if (Number.isFinite(ms) && ms <= now) {
      if (next === limits) next = { ...limits };
      next[key] = null;
      pruned = true;
    }
  }
  if (pruned && next.reached) {
    const stillFull = (next.five_hour?.used >= 100) || (next.seven_day?.used >= 100);
    if (!stillFull) next.reached = null;
  }
  return next;
}

/** 返回 five_hour / seven_day 中最早的未来 resets_at（ms），没有则 null */
export function nextLimitExpiry(limits, now = Date.now()) {
  if (!limits || typeof limits !== 'object') return null;
  let earliest = null;
  for (const key of ['five_hour', 'seven_day']) {
    const at = limits[key]?.resets_at;
    const ms = at ? parseInstant(at) : NaN;
    if (Number.isFinite(ms) && ms > now && (earliest == null || ms < earliest)) {
      earliest = ms;
    }
  }
  return earliest;
}

function mergeLimitsKeepingMeta(prev, next) {
  if (!prev || typeof prev !== 'object') return next;
  if (!next || typeof next !== 'object') return prev;
  // Codex 设置页 windows 转换来的数据不含 credits/reset_cards/account，合并时保留原有字段；
  // 但不含 reached 时，不能把旧窗口的上限警告一直留到新窗口还有余量的时候。
  const merged = { ...prev, ...next };
  if (!('five_hour' in next) && prev.five_hour) merged.five_hour = prev.five_hour;
  if (!('seven_day' in next) && prev.seven_day) merged.seven_day = prev.seven_day;
  if (!('reached' in next) && !(merged.five_hour?.used >= 100) && !(merged.seven_day?.used >= 100)) {
    delete merged.reached;
  }
  return merged;
}

function dropProfileLimitsFromInstances(device, agent, profileId) {
  const dev = usageDeviceKey(device);
  let changed = false;
  for (const [k, entry] of instanceMem) {
    if (!k.startsWith(`${dev}::`)) continue;
    const d = entry?.data;
    if (!d || d.agent !== agent || (d.profile_id || d.account?.id) !== profileId || !hasLimitData(d.limits)) continue;
    touchSet(instanceMem, k, { ...entry, data: { ...d, limits: null } });
    changed = true;
  }
  if (changed) saveMap(INSTANCE_KEY, instanceMem, MAX_INSTANCES);
}

/** 读取某个会话的缓存用量；如对应账号有更新的共享额度，优先合并进去 */
export function readInstanceUsage(device, id) {
  if (!id) return null;
  ensureHydrated();
  const entry = instanceMem.get(instanceKey(device, id));
  const data = entry?.data ?? null;
  if (!data) return null;
  const pid = data.profile_id || data.account?.id;
  if (data.agent && pid) {
    const shared = limitsMem.get(profileKey(device, data.agent, pid));
    if (shared?.limits && hasLimitData(shared.limits)) {
      const best = pickNewerLimits(data.limits, shared.limits);
      if (best !== data.limits) {
        return { ...data, limits: mergeLimitsKeepingMeta(data.limits, best) };
      }
    }
  }
  return data;
}

/** 写入某个会话最新取到的 `/chat/usage`，并同步更新对应账号的共享额度缓存 */
export function writeInstanceUsage(device, id, data) {
  if (!id || !data || typeof data !== 'object') return data;
  ensureHydrated();
  const now = Date.now();
  const ik = instanceKey(device, id);
  const agent = data.agent || null;
  const pid = data.profile_id || data.account?.id || null;
  let nextData = data;
  if (agent && pid) {
    const pk = profileKey(device, agent, pid);
    if (hasLimitData(data.limits)) {
      const prev = limitsMem.get(pk);
      const prevTs = limitsTimestamp(prev?.limits, prev?.at);
      const nextTs = limitsTimestamp(data.limits, 0);
      if (prev?.limits && prevTs > nextTs && (nextTs || limitsTimestamp(prev.limits))) {
        nextData = { ...data, limits: mergeLimitsKeepingMeta(data.limits, prev.limits) };
      } else {
        touchSet(limitsMem, pk, { limits: data.limits, at: nextTs || now });
        saveMap(LIMITS_KEY, limitsMem, MAX_PROFILES);
      }
    } else if ('limits' in data && limitsMem.has(pk)) {
      limitsMem.delete(pk);
      profileMem.delete(pk);
      saveMap(PROFILE_KEY, profileMem, MAX_PROFILES);
      dropProfileLimitsFromInstances(device, agent, pid);
      saveMap(LIMITS_KEY, limitsMem, MAX_PROFILES);
    }
  }
  touchSet(instanceMem, ik, { data: nextData, at: now });
  saveMap(INSTANCE_KEY, instanceMem, MAX_INSTANCES);
  emit({ kind: 'instance', device: usageDeviceKey(device), id, agent, profileId: pid });
  return nextData;
}

/** 读取某个账号在设置页缓存的用量响应 */
export function readProfileUsage(device, agent, profileId) {
  if (!agent || !profileId) return null;
  ensureHydrated();
  const pk = profileKey(device, agent, profileId);
  const saved = profileMem.get(pk)?.data ?? null;
  const shared = limitsMem.get(pk);
  if (!shared || (saved && limitsTimestamp(saved.limits, saved.at) >= shared.at)) return saved;
  const limits = shared.limits;
  const result = { ...saved, state: 'ok', stale: false, at: shared.at, limits };
  // 设置页的 Codex 主额度使用 windows，额外的模型桶只在账号查询返回。
  if (agent !== 'codex' || (!limits.five_hour && !limits.seven_day)) return result;
  const old = saved?.limits?.windows ?? [];
  const windows = [];
  for (const [role, win] of [['primary', limits.five_hour], ['secondary', limits.seven_day]]) {
    if (!win) continue;
    const previous = old.find(w => !w.bucket && w.role === role);
    windows.push({ id: 'codex:' + role, bucket: '', role, ...previous, ...win });
  }
  return { ...result, limits: { ...limits, windows: windows.concat(old.filter(w => w.bucket)) } };
}

/** 清除某个账号的用量缓存（重新登录、退出登录、删除账号或后端凭据已刷新时调用，避免残留旧额度或 logged_out） */
export function clearProfileUsage(device, agent, profileId) {
  if (!agent || !profileId) return;
  ensureHydrated();
  const pk = profileKey(device, agent, profileId);
  const hadProfile = profileMem.delete(pk);
  const hadLimits = limitsMem.delete(pk);
  if (hadProfile) saveMap(PROFILE_KEY, profileMem, MAX_PROFILES);
  if (hadLimits) saveMap(LIMITS_KEY, limitsMem, MAX_PROFILES);
  dropProfileLimitsFromInstances(device, agent, profileId);
  emit({ kind: 'profile', device: usageDeviceKey(device), agent, profileId });
}

/** 写入某个账号的用量响应，并同步更新共享额度缓存（供会话页和侧栏优先读取） */
export function writeProfileUsage(device, agent, profileId, data) {
  if (!agent || !profileId || !data || typeof data !== 'object') return;
  ensureHydrated();
  const pk = profileKey(device, agent, profileId);
  const now = Date.now();
  if (data.state === 'logged_out') {
    const next = { state: 'logged_out', at: Number(data.at) || now };
    touchSet(profileMem, pk, { data: next, at: now });
    limitsMem.delete(pk);
    saveMap(PROFILE_KEY, profileMem, MAX_PROFILES);
    saveMap(LIMITS_KEY, limitsMem, MAX_PROFILES);
    dropProfileLimitsFromInstances(device, agent, profileId);
    emit({ kind: 'profile', device: usageDeviceKey(device), agent, profileId });
    return;
  }
  if (data.state !== 'ok') return;
  const prev = profileMem.get(pk);
  const prevAt = Number(prev?.data?.at) || 0;
  const nextAt = Number(data.at) || now;
  if (prev?.data?.state === 'ok' && prevAt > 0 && (nextAt < prevAt || (nextAt === prevAt && prev.data.stale === false && data.stale === true))) return;
  const next = { ...data, at: nextAt };
  touchSet(profileMem, pk, { data: next, at: now });
  saveMap(PROFILE_KEY, profileMem, MAX_PROFILES);
  const chatLimits = toChatLimits(next);
  if (chatLimits) {
    const oldLimits = limitsMem.get(pk);
    const oldTs = limitsTimestamp(oldLimits?.limits, oldLimits?.at);
    const newTs = limitsTimestamp(chatLimits, nextAt);
    if (!oldLimits?.limits || !(oldTs > 0) || newTs >= oldTs) {
      touchSet(limitsMem, pk, { limits: mergeLimitsKeepingMeta(oldLimits?.limits, chatLimits), at: newTs || nextAt });
      saveMap(LIMITS_KEY, limitsMem, MAX_PROFILES);
    }
  }
  emit({ kind: 'profile', device: usageDeviceKey(device), agent, profileId });
}

/**
 * 提取会话侧栏底部展示的圆形额度指标：
 * - Claude / Codex / 第三方：优先读取 `five_hour` 和 `seven_day`；
 * - Antigravity：按当前模型选取对应的 `groups`（Gemini 或 Claude and GPT）。
 */
export function usageQuotaMeters(limits, { short5h = '5h', short7d = '7d', label5h = '5h', label7d = '7d', model = null } = {}) {
  if (!limits || typeof limits !== 'object') return [];
  const toItem = (key, shortLabel, label, win) => {
    if (!win || !Number.isFinite(win.used)) return null;
    const pct = Math.round(Math.min(100, Math.max(0, win.used)));
    const level = win.used > 85 ? 'high' : win.used > 60 ? 'mid' : 'low';
    return { key, shortLabel, label, used: win.used, pct, level, resetsAt: win.resets_at ?? null };
  };
  const direct = [
    toItem('5h', short5h, label5h, limits.five_hour),
    toItem('7d', short7d, label7d, limits.seven_day),
  ].filter(Boolean);
  if (direct.length) return direct;

  const groups = Array.isArray(limits.groups) ? limits.groups.filter((g) => g && Number.isFinite(g.used)) : [];
  if (!groups.length) return [];
  const wantGemini = !model || model === 'default' || /gemini/i.test(model);
  const matched = groups.filter((g) => /gemini/i.test(String(g.group || '')) === wantGemini);
  const chosenGroup = matched[0]?.group ?? groups[0]?.group;
  const rows = groups.filter((g) => g.group === chosenGroup);
  return rows
    .map((g, i) => {
      const win = String(g.window || '');
      const is5h = win === '5h';
      const is7d = win === 'weekly' || win === '7d';
      const shortLabel = is5h ? short5h : is7d ? short7d : win || g.name || `#${i + 1}`;
      const baseLabel = is5h ? label5h : is7d ? label7d : g.name || win;
      const fullLabel = g.group ? `${g.group} · ${baseLabel}` : baseLabel;
      return toItem(g.id || `${g.group}:${win}:${i}`, shortLabel, fullLabel, g);
    })
    .filter(Boolean)
    .slice(0, 2);
}

/** 仅供单元测试重置内存缓存 */
export function _resetUsageCache() {
  instanceMem.clear();
  profileMem.clear();
  limitsMem.clear();
  listeners.clear();
  hydrated = false;
}
