// 直连的共享电脑：只同步地址和备注，访问码由当前管理台标签页持有。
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
  reconcileDirect(items);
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
let lastSyncedAt = 0;

// 以平台列表为准，不自动上传其他客户端可能已经移除的旧记录。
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
      if (JSON.stringify(cloud) !== JSON.stringify(before)) write(cloud);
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
        reconcileDirect(listDirect());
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

function reconcileDirect(items) {
  if (window.top === window) return;
  const rtc = window.top?.__llrtc;
  for (const target of rtc?.sharedDevices?.() ?? []) {
    const item = items.find((x) => 'direct-' + x.id === target.id && x.url === target.url);
    if (!item) rtc.removeShared(target.id);
    else rtc.renameShared(target.id, directName(item));
  }
}

// 先验证访问码再保存；新增失败或修改访问码失败时保留原来的连接。
export async function connectDirect(raw, code, remark, loggedIn, existing) {
  const fail = (code) => { throw Object.assign(new Error(code), { code }); };
  const url = normalizeUrl(/^[a-z][a-z0-9+.-]*:\/\//i.test(raw.trim()) ? raw : 'https://' + raw.trim());
  if (!url) fail('SHARED_PC_BAD_URL');
  if (!url.startsWith('https://')) fail('SHARED_PC_HTTPS');
  if (!code.trim()) fail('SHARED_PC_CODE_REQUIRED');
  const rtc = window.top.__llrtc;
  if (!rtc?.prepareShared) fail('SHARED_PC_UPGRADE');
  let commit;
  try {
    commit = await rtc.prepareShared(url, code);
  } catch (e) {
    fail(e?.message?.startsWith('SHARED_PC_') ? e.message : 'SHARED_PC_UNREACHABLE');
  }
  try {
    if (!existing) await addDirectCloud(url, remark, loggedIn);
    const item = existing ?? listDirect().find((x) => x.url === url);
    if (!item) fail('SHARED_PC_NOT_FOUND');
    commit('direct-' + item.id, directName(item));
  } catch (e) {
    commit(null);
    throw e;
  }
}
