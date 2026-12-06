// 项目置顶规则：
// - 已登录看看账号且是自己名下的电脑：置顶写进那台电脑的 /projects，跨端同步；
// - 未登录看看账号，或目标电脑是共享电脑：置顶只保存在当前 App / 浏览器的 localStorage，
//   不写回服务端 /projects，也不受共享电脑上他人置顶状态影响。

export const LOCAL_PINS_KEY = 'looklook.project-pins';

function normalizeDir(p) {
  const s = /^[a-z]:[\\/]/i.test(p ?? '') || (p ?? '').includes('\\') ? p.replace(/\//g, '\\').toLowerCase() : p ?? '';
  return s.replace(/[\\/]+$/, '');
}

/** 该电脑上的项目置顶是否只在本地 App / 浏览器生效。 */
export function useLocalProjectPin({ loggedIn, device, devices }) {
  if (!loggedIn) return true;
  return Boolean(device && devices?.byId?.(device)?.shared);
}

/** 本机电脑无论是否处于多设备模式（例如未登录时添加/移除共享电脑）都归到同一命名空间 ''，共享电脑按设备 ID 隔离。 */
export function localPinKey(device, workdir, defId = null) {
  const scope = !device || (defId && device === defId) ? '' : device;
  return `${scope}\n${normalizeDir(workdir)}`;
}

export function readLocalPins(storage = globalThis.localStorage) {
  try {
    const v = JSON.parse(storage?.getItem?.(LOCAL_PINS_KEY) ?? 'null');
    if (!v || typeof v !== 'object' || Array.isArray(v)) return {};
    const out = {};
    for (const [k, val] of Object.entries(v)) {
      if (val) out[k] = true;
    }
    return out;
  } catch {
    return {};
  }
}

export function writeLocalPins(pins, storage = globalThis.localStorage) {
  try {
    storage?.setItem?.(LOCAL_PINS_KEY, JSON.stringify(pins));
  } catch {
    /* 无痕模式或禁用存储：本次会话内仍生效 */
  }
}

export function isLocalPinned(pins, device, workdir, defId = null) {
  return Boolean(pins?.[localPinKey(device, workdir, defId)]);
}

export function setLocalPin(pins, device, workdir, pinned, defId = null) {
  const key = localPinKey(device, workdir, defId);
  const next = { ...(pins ?? {}) };
  if (pinned) next[key] = true;
  else delete next[key];
  return next;
}
