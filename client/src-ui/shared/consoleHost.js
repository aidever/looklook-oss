// An optional host can be installed before main.jsx is imported. The classic entry
// never imports an alternate renderer or talks to another window.
export const consoleHost = {};

export function consolePath(pathname) {
  const base = consoleHost.base;
  if (!base || !pathname.startsWith(base + '/')) return pathname;
  return pathname.slice(base.length);
}

export function consoleHref(path) {
  return consoleHost.base && /^\/(?!\/)/.test(path) ? consoleHost.base + path : path;
}

export function consoleKey(key) {
  return consoleHost.key ? consoleHost.key(key) : key;
}
