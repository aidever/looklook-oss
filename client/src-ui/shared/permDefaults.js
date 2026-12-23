// 新建 AI 会话默认权限（跟随设置里的 default_full_access）与“切权限后提示修改默认设置”的纯逻辑。

export const defaultFullAccess = (settings) => settings?.default_full_access ?? true;

/**
 * 某个工具的会话权限模式对应到设置里的 `default_full_access` 布尔值。
 * `plan` / `acceptEdits` / `auto` / `readOnly` 多为单次会话的临时模式，不触发改默认设置。
 */
export function modeToDefaultFullAccess(agent, mode) {
  if (!mode) return null;
  if (agent === 'codex') {
    if (mode === 'fullAccess' || mode === 'fullGuarded') return true;
    if (mode === 'workspaceWrite' || mode === 'askCommands') return false;
    return null;
  }
  if (agent === 'claude' || agent === 'agy') {
    if (mode === 'bypassPermissions') return true;
    if (mode === 'default') return false;
    return null;
  }
  return null;
}

function toMs(value) {
  if (typeof value === 'number' && Number.isFinite(value)) return value;
  if (typeof value === 'string' && value) {
    const ms = Date.parse(value);
    if (Number.isFinite(ms)) return ms;
  }
  return null;
}

/**
 * 判断是不是“新建会话”：
 * - 还没有发过用户消息：算新建会话（无论停了多久）；
 * - 刚发出第一条消息（<= 1 条）且创建时间在 15 分钟内：也算新建会话（覆盖草稿页刚建完立刻切权限的场景）；
 * - 其余已有历史的会话不提示，避免打扰。
 */
export function isNewSessionForPermOffer({ items, createdAt = null, now = Date.now(), maxAgeMs = 15 * 60 * 1000 }) {
  const userCount = (items ?? []).filter((x) => x?.k === 'user').length;
  if (userCount === 0) return true;
  if (userCount === 1) {
    const ts = toMs(createdAt);
    return ts !== null && now - ts >= 0 && now - ts <= maxAgeMs;
  }
  return false;
}

/**
 * 用户在会话里手动切换权限模式后，决定是否提示同步修改设置里的 `default_full_access`。
 * 返回 `{ target, mode }` 或 `null`。
 */
export function evaluateDefaultPermOffer({ agent, mode, currentDefault, items, createdAt = null, isAdmin = false, dismissed = false, now = Date.now() }) {
  if (!isAdmin || dismissed || typeof currentDefault !== 'boolean') return null;
  const target = modeToDefaultFullAccess(agent, mode);
  if (target === null || target === currentDefault) return null;
  if (!isNewSessionForPermOffer({ items, createdAt, now })) return null;
  return { target, mode };
}
