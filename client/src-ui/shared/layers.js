// 层栈与返回键（docs/REMOTE_UX_2026-11-07.md §2.2、§7、§8.1）。
//
// 弹窗、底部菜单、全屏预览、看大图、多选模式这些“层”打开时压一条历史记录（地址不变，state 里带层数）：
// - 手机的返回键 / 返回手势、浏览器后退、鼠标侧键：关掉最上面那一层，不会一下退出页面；
// - 用 ×、Esc、点遮罩关掉时，自己把压进去的那条用掉（history.back），历史记录里不留空层；
// - 层里点链接去了别的页面：不去动历史（那条已经不在当前位置）。
// 前进键落到一条已经关掉的层上：把它换成普通记录（相当于空按一次），不重新打开。
//
// 另外两件和历史记录有关的事也在这里：从链接直接打开深层页面时垫一条首页（返回回到首页而不是离开网站），
// 桌面 App（没有浏览器的前进 / 后退按钮）的 ⌘[ / ⌘]、Alt+← / →、鼠标侧键。
import { consoleHost, consoleHref, consolePath } from './consoleHost.js';
import { useEffect, useRef } from 'react';

import { IS_MAC } from './hotkeys.js';

// React 同一轮可能同时卸载菜单、挂载确认框。按最终可见层数同步，
// 复用已有的历史位置，避免异步 history.back() 把刚打开的层也退掉。
const stack = [];

let scheduled = false;
let consuming = false;
// 抽屉盖住会话时两者会同时挂载。每个地址只管理自己的层，不能跨路由回退。
const visibleLayers = () => stack.filter(layer => !layer.popped && layer.url === window.location.href);
const depthOf = () => {
  const depth = window.history.state?.llLayer;
  return Number.isSafeInteger(depth) && depth > 0 && depth < window.history.length ? depth : 0;
};

function syncLayers() {
  scheduled = false;
  if (consuming) return;
  const depth = depthOf();
  const count = visibleLayers().length;
  if (depth > count) {
    consuming = true;
    window.history.go(count - depth);
    return;
  }
  for (let i = depth; i < count; i++) {
    window.history.pushState({ ...window.history.state, llLayer: i + 1 }, '');
  }
}

function scheduleSync() {
  if (scheduled) return;
  scheduled = true;
  queueMicrotask(syncLayers);
}

function onPop() {
  if (consuming) {
    consuming = false;
    scheduleSync();
    return;
  }
  const depth = depthOf();
  const live = visibleLayers();
  if (depth > live.length) {
    // 前进到已关闭的弹层，不重新执行关联操作。
    const { llLayer, ...rest } = window.history.state;
    window.history.replaceState(Object.keys(rest).length ? rest : null, '');
    return;
  }
  for (const layer of live.slice(depth).reverse()) {
    // 编辑器需要先确认放弃。确认框出现前恢复保护，取消后仍可再次返回。
    if (layer.retain()) {
      syncLayers();
      layer.close();
      break;
    }
    layer.popped = true;
    layer.close();
  }
}

if (typeof window !== 'undefined') window.addEventListener('popstate', onPop);

/** 每个可见浮层占用一条记录。depth 用于没有独立 URL 的会话内文件夹。 */
export function useLayer(open, onClose, { history = true, retain = false, depth = 1 } = {}) {
  const close = useRef(onClose);
  close.current = onClose;
  const guard = useRef(retain);
  guard.current = retain;
  useEffect(() => {
    if (!open || !history || !depth) return undefined;
    const entries = Array.from({ length: depth }, () => ({
      url: window.location.href, close: () => close.current?.(), retain: () => guard.current,
    }));
    stack.push(...entries);
    scheduleSync();
    return () => {
      for (const layer of entries) {
        const i = stack.indexOf(layer);
        if (i >= 0) stack.splice(i, 1);
      }
      scheduleSync();
    };
  }, [open, history, depth]);
}

/** 现在有没有打开着的层（返回键会先关它）。 */
export const hasLayer = () => visibleLayers().length > 0;

/** 触屏（没有鼠标悬停）：浮层在这里通常是整屏或底部弹出的，返回键应该先关它；桌面上的小浮层点别处就关，不进历史。 */
export const touchUi = typeof window !== 'undefined' && Boolean(window.matchMedia?.('(hover: none) and (pointer: coarse)').matches);

/**
 * 从链接直接打开深层页面（飞书通知里的会话链接等）：先把这条记录换成首页、再压回目标页，
 * 这样返回回到首页，而不是离开网站（§7.2 最后一行）。每个标签页只做一次（刷新不再垫）。
 */
export function baseDeepLink(isDeep) {
  try {
    if (sessionStorage.getItem('ll-based')) return;
    sessionStorage.setItem('ll-based', '1');
    const nav = performance.getEntriesByType?.('navigation')?.[0];
    if (nav && nav.type !== 'navigate') return;
    const { pathname, search, hash } = window.location;
    if (!isDeep(consolePath(pathname)) || window.history.state) return;
    window.history.replaceState(null, '', consoleHref('/'));
    window.history.pushState({ llUp: true }, '', pathname + search + hash);
  } catch {
    /* 隐私模式等拿不到 sessionStorage：不垫 */
  }
}

export const isDesktopApp = (() => {
  try {
    return Boolean(window.__LOOKLOOK_DESKTOP__ || window.top.__LOOKLOOK_DESKTOP__);
  } catch {
    return Boolean(window.__LOOKLOOK_DESKTOP__);
  }
})();

/** 焦点在终端里（iframe）或者输入框里：Alt+← / → 是按词移动，不当成后退。 */
function editing(e) {
  const el = e.target;
  if (!el || el === document.body) return false;
  return el.tagName === 'IFRAME' || el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable;
}

/**
 * 桌面 App 的前进 / 后退（浏览器里有自己的按钮和快捷键，不重复处理）：mac ⌘[ / ⌘]，其他 Alt+← / →，鼠标侧键。
 * 终端里的按键由 term-inject.js 发来 looklook:nav（它知道哪些键该留给终端）。
 */
export function installDesktopNav() {
  if (!isDesktopApp && !consoleHost.desktopNavigation) return () => {};
  const go = (dir) => (dir < 0 ? window.history.back() : window.history.forward());
  const key = (e) => {
    if (IS_MAC && e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey && (e.key === '[' || e.key === ']')) {
      e.preventDefault();
      return go(e.key === '[' ? -1 : 1);
    }
    if (!IS_MAC && e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight') && !editing(e)) {
      e.preventDefault();
      go(e.key === 'ArrowLeft' ? -1 : 1);
    }
  };
  const mouse = (e) => {
    if (e.button !== 3 && e.button !== 4) return;
    e.preventDefault();
    go(e.button === 3 ? -1 : 1);
  };
  const msg = (e) => {
    if (e.data?.type !== 'looklook:nav') return;
    if (e.origin !== window.location.origin) return;
    if (![...document.querySelectorAll('iframe')].some((f) => f.contentWindow === e.source)) return;
    go(e.data.dir < 0 ? -1 : 1);
  };
  window.addEventListener('keydown', key);
  window.addEventListener('mouseup', mouse);
  window.addEventListener('message', msg);
  return () => {
    window.removeEventListener('keydown', key);
    window.removeEventListener('mouseup', mouse);
    window.removeEventListener('message', msg);
  };
}
