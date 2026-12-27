import { consoleKey } from './consoleHost.js';
// 每台电脑的状态缓存（docs/TRANSPORT_DESIGN_2026-12-09.md §7.2，合并原远程快照）：
// - `status`、`instances`、`folders` 按电脑存内存 + localStorage（key 带电脑 id，值 `{ ver, at, data }`）。
// - 单条上限 512 KB，超了不存（并清理同 key 的旧缓存）；读写全包 try/catch，坏数据自动忽略。
// - 切电脑时先用缓存渲染并标“刚才的状态”，订阅带缓存里的 `ver` 作 `?since=`，快照回来或 open 后无变化再去掉标记。
// - 远程打开（WebRTC）首屏也复用这套缓存，退出登录 / 会话过期时清掉。
import { rtcMode } from './api.js';

export const MAX_CACHE_BYTES = 512 * 1024;
/** 缓存最多用这么久（太旧了不如等最新的）。 */
const MAX_AGE = 14 * 86400_000;
const KEY_PREFIX = consoleKey('ll.state.v1:');
const LEGACY_KEY = consoleKey('ll-snap-v1');
const LAST_STATUS_DEV_KEY = `${KEY_PREFIX}meta:lastStatusDev`;

const encoder = new TextEncoder();

function normalizeDev(dev) {
  if (!dev || dev === 'self') return 'self';
  return String(dev);
}

function defaultStorage() {
  try {
    return typeof localStorage !== 'undefined' ? localStorage : null;
  } catch {
    return null;
  }
}

function isValidPayload(kind, data) {
  if (kind === 'instances') return Array.isArray(data);
  if (kind === 'folders') return Boolean(data && typeof data === 'object' && Array.isArray(data.items));
  if (kind === 'status' || kind === 'devices') return Boolean(data && typeof data === 'object' && !Array.isArray(data));
  return data !== undefined;
}

/**
 * 创建按电脑分键的状态缓存（内存 + localStorage），测试可注入假 storage、上限与时钟。
 */
export function createStateCache({
  storage = defaultStorage,
  maxBytes = MAX_CACHE_BYTES,
  maxAge = MAX_AGE,
  now = () => Date.now(),
  prefix = KEY_PREFIX,
} = {}) {
  const mem = new Map();
  const getStorage = () => {
    try {
      return typeof storage === 'function' ? storage() : storage;
    } catch {
      return null;
    }
  };

  const storageKey = (kind, dev) => `${prefix}${kind}:${normalizeDev(dev)}`;

  function parseRaw(kind, raw) {
    if (typeof raw !== 'string' || !raw) return null;
    let parsed;
    try {
      parsed = JSON.parse(raw);
    } catch {
      return null;
    }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return null;
    if (typeof parsed.at !== 'number' || !Number.isFinite(parsed.at)) return null;
    if (now() - parsed.at >= maxAge) return null;
    if (!isValidPayload(kind, parsed.data)) return null;
    const ver = typeof parsed.ver === 'string' && parsed.ver ? parsed.ver : null;
    return { ver, at: parsed.at, data: parsed.data };
  }

  function read(kind, dev) {
    const key = storageKey(kind, dev);
    if (mem.has(key)) {
      const hit = mem.get(key);
      if (!hit || now() - hit.at >= maxAge) {
        mem.delete(key);
        return null;
      }
      return hit;
    }
    const st = getStorage();
    if (!st) return null;
    let raw = null;
    try {
      raw = st.getItem(key);
    } catch {
      return null;
    }
    const entry = parseRaw(kind, raw);
    if (!entry) return null;
    mem.set(key, entry);
    return entry;
  }

  function write(kind, dev, data, ver = undefined) {
    if (!isValidPayload(kind, data)) return false;
    const key = storageKey(kind, dev);
    let nextVer = typeof ver === 'string' && ver ? ver : null;
    // 普通 GET 刷新（未传 ver）且内容与已有缓存一致时，保留原 ver，免得下次订阅丢失 ?since=
    if (ver === undefined) {
      const prev = read(kind, dev);
      if (prev?.ver) {
        try {
          if (JSON.stringify(prev.data) === JSON.stringify(data)) nextVer = prev.ver;
        } catch {
          /* 忽略 */
        }
      }
    }
    const entry = {
      ver: nextVer,
      at: now(),
      data,
    };
    let raw;
    try {
      raw = JSON.stringify(entry);
    } catch {
      return false;
    }
    const size = raw.length > maxBytes ? raw.length : encoder.encode(raw).byteLength;
    if (size > maxBytes) {
      // 超出单条上限：不存内存也不存 localStorage，同时删掉旧的免得重开读到过期数据
      mem.delete(key);
      const st = getStorage();
      if (st) {
        try {
          st.removeItem(key);
        } catch {
          /* 忽略 */
        }
      }
      return false;
    }
    mem.set(key, entry);
    const st = getStorage();
    if (st) {
      try {
        st.setItem(key, raw);
      } catch {
        // 存满 / 无痕模式等：内存里仍留着，不抛错
      }
    }
    return true;
  }

  function remove(kind, dev) {
    const key = storageKey(kind, dev);
    mem.delete(key);
    const st = getStorage();
    if (st) {
      try {
        st.removeItem(key);
      } catch {
        /* 忽略 */
      }
    }
  }

  function clear() {
    mem.clear();
    const st = getStorage();
    if (!st) return;
    try {
      const keys = [];
      for (let i = 0; i < st.length; i++) {
        const k = st.key(i);
        if (k && (k.startsWith(prefix) || k === LEGACY_KEY)) keys.push(k);
      }
      for (const k of keys) st.removeItem(k);
    } catch {
      /* 忽略 */
    }
  }

  function keyedEntriesOf(kind) {
    const out = [];
    const seen = new Set();
    const kindPrefix = `${prefix}${kind}:`;
    for (const [k, v] of mem.entries()) {
      if (!k.startsWith(kindPrefix) || !v || now() - v.at >= maxAge) continue;
      seen.add(k);
      out.push({ dev: k.slice(kindPrefix.length), entry: v });
    }
    const st = getStorage();
    if (st) {
      try {
        for (let i = 0; i < st.length; i++) {
          const k = st.key(i);
          if (!k || !k.startsWith(kindPrefix) || seen.has(k)) continue;
          const entry = parseRaw(kind, st.getItem(k));
          if (entry) {
            mem.set(k, entry);
            out.push({ dev: k.slice(kindPrefix.length), entry });
          }
        }
      } catch {
        /* 忽略 */
      }
    }
    return out;
  }

  function entriesOf(kind) {
    return keyedEntriesOf(kind).map((x) => x.entry);
  }

  return { read, write, remove, clear, entriesOf, keyedEntriesOf, storageKey };
}

const stateCache = createStateCache();

function readLastStatusDev() {
  try {
    return localStorage.getItem(LAST_STATUS_DEV_KEY) || 'self';
  } catch {
    return 'self';
  }
}

function writeLastStatusDev(dev) {
  try {
    localStorage.setItem(LAST_STATUS_DEV_KEY, normalizeDev(dev));
  } catch {
    /* 忽略 */
  }
}

/** 读某台电脑缓存的 status 条目 `{ ver, at, data }`。 */
export function snapStatusEntry(dev) {
  return stateCache.read('status', dev);
}

/**
 * 上次的 `/status`（标了 `_snap`，界面据此知道是旧数据）。
 * - 传了 `dev`：按电脑读缓存（本机和远程都生效）；
 * - 不传 `dev`（首屏启动）：只在远程 `rtcMode` 返回上次已登录的快照，供启动页收起骨架。
 */
export function snapStatus(dev) {
  if (dev !== undefined) {
    const hit = stateCache.read('status', dev);
    return hit?.data ? { ...hit.data, _snap: true } : undefined;
  }
  if (!rtcMode) return undefined;
  const hit = stateCache.read('status', readLastStatusDev()) ?? stateCache.read('status', 'self');
  return hit?.data?.account?.logged_in ? { ...hit.data, _snap: true } : undefined;
}

/** 有没有远程首屏快照（启动页据此决定能不能马上收起骨架）。 */
export const hasSnapshot = () => Boolean(snapStatus());

/** 记住某台电脑的 `/status`（带可选 `ver`，供下次订阅作 `?since=`）。 */
export function rememberStatus(s, dev = 'self', ver = undefined) {
  if (!s || typeof s !== 'object') return;
  if (rtcMode && !s.account?.logged_in) {
    clearSnapshot();
    return;
  }
  stateCache.write('status', dev, s, ver);
  if (rtcMode) writeLastStatusDev(dev);
}

/** 上次的电脑列表（`fetchDevices` 的格式，只在远程模式用）。 */
export function snapDevices() {
  if (!rtcMode) return null;
  return stateCache.read('devices', 'global')?.data ?? null;
}

export function rememberDevices(d) {
  if (!rtcMode || !d) return;
  stateCache.write('devices', 'global', d, null);
}

// 这次打开页面里看到过的会话（id → 会话），本机、局域网打开也记：手机上从会话列表点进整页会话（/t/）时，
// 列表那边已经卸掉了，整页会话还没拿到自己的信息前靠它知道是不是对话会话，不先显示成终端
const seenInst = new Map();
const seenInstDev = new Map();

export function rememberInstance(inst) {
  if (inst?.id && !inst.archived_at) seenInst.set(inst.id, inst);
}

// 会话移出活动列表后，离线快照也不能再显示旧会话。删掉版本号让下次订阅拿到新快照。
export function forgetInstances(ids, devices) {
  for (const id of ids) {
    seenInst.delete(id);
    seenInstDev.delete(id);
  }
  for (const dev of new Set(['self', ...devices])) {
    const cached = snapInstances(dev);
    if (!cached) continue;
    const keep = cached.filter(i => !ids.has(i.id));
    if (keep.length !== cached.length) stateCache.write('instances', dev, keep, null);
  }
}

/** 读某台电脑缓存的会话列表条目 `{ ver, at, data }`。 */
export function snapInstancesEntry(dev) {
  return stateCache.read('instances', dev);
}

/** 上次某台电脑（单台时为 `'self'`）的会话列表。 */
export function snapInstances(dev) {
  const items = stateCache.read('instances', dev)?.data;
  return Array.isArray(items) ? items : null;
}

/** 见过的某个会话（这次打开里见过的，没有就从缓存里找），只用来先显示。 */
export function knownInstance(id) {
  if (seenInst.has(id)) return seenInst.get(id);
  for (const entry of stateCache.entriesOf('instances')) {
    const hit = Array.isArray(entry.data) ? entry.data.find((i) => i?.id === id) : null;
    if (hit) return hit;
  }
  return null;
}

/** 见过的某个会话所在的电脑 id（优先返回具体设备 id；未知时返回 null）。 */
export function knownInstanceDevice(id) {
  if (!id) return null;
  const seen = seenInstDev.get(id);
  if (seen && seen !== 'self') return seen;
  let foundSelf = seen === 'self';
  for (const { dev, entry } of stateCache.keyedEntriesOf('instances')) {
    const hit = Array.isArray(entry.data) && entry.data.some((i) => i?.id === id);
    if (!hit) continue;
    if (dev !== 'self') return dev;
    foundSelf = true;
  }
  return foundSelf ? 'self' : null;
}

/** 记住某台电脑的会话列表（带可选 `ver`，供下次订阅作 `?since=`）。 */
export function rememberInstances(dev, items, ver = undefined) {
  if (!Array.isArray(items)) return;
  const normDev = normalizeDev(dev);
  for (const i of items) {
    rememberInstance(i);
    if (i?.id && !i.archived_at && (normDev !== 'self' || !seenInstDev.has(i.id))) {
      seenInstDev.set(i.id, normDev);
    }
  }
  stateCache.write('instances', dev, items, ver);
}

/** 读某台电脑缓存的项目历史目录条目 `{ ver, at, data }`。 */
export function snapFoldersEntry(dev) {
  return stateCache.read('folders', dev);
}

/** 上次某台电脑缓存的项目历史目录 `{ items, persistent }`。 */
export function snapFolders(dev) {
  return stateCache.read('folders', dev)?.data ?? null;
}

/** 记住某台电脑的项目历史目录（带可选 `ver`，供下次订阅作 `?since=`）。 */
export function rememberFolders(dev, data, ver = undefined) {
  if (!data || !Array.isArray(data.items)) return;
  stateCache.write('folders', dev, data, ver);
}

export function clearSnapshot() {
  seenInstDev.clear();
  stateCache.clear();
  try {
    localStorage.removeItem(LAST_STATUS_DEV_KEY);
    localStorage.removeItem(LEGACY_KEY);
  } catch {
    /* 忽略 */
  }
}
