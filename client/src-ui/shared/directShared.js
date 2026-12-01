// 直连的共享电脑：远程打开时，有些共享电脑浏览器自己就能打开（公网地址、或者正好在同一个局域网），
// 不用经账户里的电脑代连、也不走中转。只记在这个浏览器里（地址 + 备注名），点“打开”在新标签页打开它自己的管理台，
// 访问码由那台电脑的页面自己问。不进电脑切换、不代发请求，保持简单。
import { useEffect, useState } from 'react';

const KEY = 'll.shared.direct';
const EVENT = 'll-direct-shared';
const MAX = 20;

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
