// 直连的共享电脑：仅存地址 + 备注名（不存访问码），点“打开”在新标签页打开它自己的管理台。
// 登录账户后同步到平台（/shared-pcs），桌面 App、局域网、远程专属地址与手机浏览器共享同一份列表；
// localStorage 保留作为首屏缓存、未登录（访客）存储以及旧服务端（尚无 /shared-pcs 接口）的降级存储。
import { useEffect, useState } from 'react';

import { platform } from './platform.js';

const KEY = 'll.shared.direct';
const EVENT = 'll-direct-shared';
const MAX = 20;
const SYNC_MIN_GAP_MS = 30_000;

function read() {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) || '[]');
    return Array.isArray(v) ? v.filter((x) => x && typeof x.id === 'string' && typeof x.url === 'string') : [];
  } catch {
    return [];
  }
}

function write(items) {
  try {
    localStorage.setItem(KEY, JSON.stringify(items));
  } catch {
    // 无痕/禁用存储：这次照样能用，只是不记住
  }
  memo = items;
  window.dispatchEvent(new Event(EVENT));
}

let memo = null;
export function listDirect() {
  if (!memo) memo = read();
  return memo;
}

/** 只认 http(s)，补上缺的 http://，去掉末尾的 / */
export function normalizeUrl(raw) {
  let s = (raw || '').trim();
  if (!s) return null;
  if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(s)) s = `http://${s}`;
  try {
    const u = new URL(s);
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return null;
    return `${u.origin}${u.pathname.replace(/\/+$/, '')}`;
  } catch {
    return null;
  }
}

export function addDirect(url, remark) {
  const items = listDirect();
  if (items.length >= MAX) throw Object.assign(new Error('too many'), { code: 'SHARED_PC_TOO_MANY' });
  const existing = items.find((x) => x.url === url);
  if (existing) return updateDirect(existing.id, { remark: remark || existing.remark });
  write([...items, { id: `d-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`, url, remark: remark || '' }]);
}

export function updateDirect(id, patch) {
  write(listDirect().map((x) => (x.id === id ? { ...x, ...patch } : x)));
}

export function removeDirect(id) {
  write(listDirect().filter((x) => x.id !== id));
}

function isLocalId(id) {
  return typeof id === 'string' && id.startsWith('d-');
}

function isUnsupportedError(err) {
  return err?.status === 404 || err?.code === 'NOT_FOUND';
}

function mapCloudItem(x) {
  return { id: String(x.id), url: x.url, remark: x.remark || '' };
}

function upsertCache(item) {
  const cur = listDirect();
  const idx = cur.findIndex((x) => x.id === item.id || x.url === item.url);
  if (idx >= 0) {
    const next = cur.slice();
    next[idx] = item;
    write(next);
  } else {
    write([...cur, item]);
  }
}

let syncing = null;
// 迁移期间编辑或删除本地记录时，等上传完成后使用云端 ID。
const migrating = new Map();
let lastSyncedAt = 0;

/**
 * 与平台同步共享电脑列表：
 * - 拉取云端 `/shared-pcs`；
 * - 把本地尚未上云的旧记录（id 以 `d-` 开头且云端没有同 url）自动补传到云端；
 * - 云端尚无该接口（404）或网络失败时静默保留本地缓存。
 */
export function syncDirectShared(loggedIn, { force = false } = {}) {
  if (!loggedIn) return Promise.resolve(listDirect());
  if (syncing) return syncing;
  if (!force && Date.now() - lastSyncedAt < SYNC_MIN_GAP_MS) return Promise.resolve(listDirect());
  syncing = (async () => {
    try {
      const before = listDirect();
      const res = await platform.get('/shared-pcs');
      // 写操作会替换数组。过期的快照不能覆盖请求期间已经确认的修改。
      if (listDirect() !== before || !Array.isArray(res?.items)) return listDirect();
      const cloud = res.items.filter((x) => x && x.id && typeof x.url === 'string').map(mapCloudItem);
      const seen = new Set(cloud.map((x) => x.url));
      const localOnly = before.filter((x) => isLocalId(x.id) && !seen.has(x.url));
      // 20 台是平台配额；未上传的记录继续保留在本地。
      const merged = [...cloud, ...localOnly];
      if (JSON.stringify(merged) !== JSON.stringify(before)) write(merged);
      for (const item of localOnly) {
        if (listDirect().filter((x) => !isLocalId(x.id)).length >= MAX) break;
        if (!listDirect().includes(item)) continue;
        const upload = platform.post('/shared-pcs', { url: item.url, remark: item.remark || '' })
          .then((saved) => {
            if (!saved?.id || !saved?.url) return item.id;
            if (listDirect().includes(item)) upsertCache(mapCloudItem(saved));
            return String(saved.id);
          })
          .catch(() => item.id);
        migrating.set(item.id, upload);
        await upload;
        migrating.delete(item.id);
      }
      lastSyncedAt = Date.now();
      return listDirect();
    } catch {
      return listDirect();
    } finally {
      syncing = null;
    }
  })();
  return syncing;
}

/** 添加共享电脑：已登录时同步到平台，旧服务端（404）或未登录时落本地。 */
export async function addDirectCloud(url, remark, loggedIn) {
  if (!loggedIn) return addDirect(url, remark);
  try {
    const saved = await platform.post('/shared-pcs', { url, remark: remark || '' });
    if (saved?.id && saved?.url) {
      upsertCache(mapCloudItem(saved));
      lastSyncedAt = Date.now();
      return saved;
    }
  } catch (err) {
    if (!isUnsupportedError(err)) throw err;
  }
  return addDirect(url, remark);
}

/** 修改备注名：已登录且已上云的记录同步到平台。 */
export async function updateDirectCloud(id, patch, loggedIn) {
  if (loggedIn && migrating.has(id)) id = await migrating.get(id);
  if (!loggedIn || isLocalId(id)) return updateDirect(id, patch);
  try {
    const saved = await platform.patch(`/shared-pcs/${encodeURIComponent(id)}`, { remark: patch.remark ?? '' });
    if (saved?.id && saved?.url) {
      upsertCache(mapCloudItem(saved));
      lastSyncedAt = Date.now();
      return saved;
    }
  } catch (err) {
    if (!isUnsupportedError(err)) throw err;
  }
  return updateDirect(id, patch);
}

function deleteResultUnknown(err) {
  return err?.code === 'NETWORK' || err?.code === 'CLIENT_UNREACHABLE';
}

// 只读对账：读取真正的账户列表，不触发本地记录补传，也不覆盖其他缓存记录。
async function cloudHasDirect(id) {
  // 本机的复用连接可能还没恢复。通过同源 HTTP 读取同一网关，短暂断线时只重试读取。
  for (const delay of [0, 300, 1000]) {
    if (delay) await new Promise((resolve) => setTimeout(resolve, delay));
    try {
      const res = await platform.get('/shared-pcs', { directHttp: true });
      if (Array.isArray(res?.items) && res.items.every((x) => x?.id != null)) {
        return res.items.some((x) => String(x.id) === id);
      }
    } catch (err) {
      if (!deleteResultUnknown(err) && !(err?.status >= 500)) break;
    }
  }
  return undefined;
}

/** 删除共享电脑：已登录且已上云的记录同步从平台删除。 */
export async function removeDirectCloud(id, loggedIn) {
  if (loggedIn && migrating.has(id)) id = await migrating.get(id);
  if (!loggedIn || isLocalId(id)) return removeDirect(id);
  const path = `/shared-pcs/${encodeURIComponent(id)}`;
  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      await platform.del(path);
    } catch (err) {
      if (isUnsupportedError(err)) return removeDirect(id);
      if (!deleteResultUnknown(err)) throw err;
      // 删除可能已提交，只是回执断了。确认为仍存在时，才对同一条记录重试一次。
      const exists = await cloudHasDirect(id);
      if (exists === true && attempt === 0) continue;
      if (exists !== false) {
        throw Object.assign(new Error('Cannot confirm shared computer deletion', { cause: err }), {
          code: 'SHARED_PC_DELETE_UNCONFIRMED',
        });
      }
    }
    removeDirect(id);
    lastSyncedAt = Date.now();
    return;
  }
}

export function directName(x) {
  if (x.remark) return x.remark;
  try {
    return new URL(x.url).host;
  } catch {
    return x.url;
  }
}

export function useDirectShared() {
  const [items, setItems] = useState(listDirect);
  useEffect(() => {
    const on = () => setItems(listDirect());
    const onStorage = (e) => {
      if (e.key === KEY) {
        memo = null;
        on();
      }
    };
    window.addEventListener(EVENT, on);
    window.addEventListener('storage', onStorage);
    return () => {
      window.removeEventListener(EVENT, on);
      window.removeEventListener('storage', onStorage);
    };
  }, []);
  return items;
}
