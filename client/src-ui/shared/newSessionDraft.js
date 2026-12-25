// 每份表单单独保存，切换项目或工具时不会覆盖另一份。只保存手动设置，缺省值仍跟随设备。
export const formKey = (user, project, launch) => 'looklook.new-form:' + JSON.stringify([user, project, launch]);
const legacy = 'looklook.new-drafts';
const fallback = new Map();

export function readForm(key, legacyProject) {
  if (fallback.has(key)) return fallback.get(key);
  try {
    const data = JSON.parse(localStorage.getItem(key) ?? 'null');
    if (data && typeof data === 'object' && !Array.isArray(data)) {
      const form = {};
      for (const field of ['text', 'name', 'shell', 'profile', 'dir']) {
        if (typeof data[field] === 'string') form[field] = data[field];
      }
      for (const field of ['term', 'superMode', 'fullAccess', 'autoStart', 'adv']) {
        if (typeof data[field] === 'boolean') form[field] = data[field];
      }
      if (data.models && typeof data.models === 'object') form.models = data.models;
      return form;
    }
    if (legacyProject) {
      const text = JSON.parse(localStorage.getItem(legacy) ?? '{}')?.[legacyProject];
      if (typeof text === 'string' && text) return { text };
    }
  } catch { /* 存储不可用或损坏 */ }
  return {};
}

export function saveForm(key, form, legacyProject) {
  try {
    if (form) localStorage.setItem(key, JSON.stringify(form));
    else localStorage.removeItem(key);
    fallback.delete(key);
  } catch {
    fallback.set(key, form ?? {});
    return;
  }
  if (!legacyProject) return;
  try {
    const old = JSON.parse(localStorage.getItem(legacy) ?? '{}');
    if (Object.hasOwn(old, legacyProject)) {
      delete old[legacyProject];
      localStorage.setItem(legacy, JSON.stringify(old));
    }
  } catch { /* 保留旧版草稿 */ }
}
