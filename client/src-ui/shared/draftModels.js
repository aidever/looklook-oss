// 新建会话页的模型列表缓存：按「电脑 + 工具 + 账号」缓存在 localStorage 里，
// 有效期内打开新建会话直接用缓存，不再每次实时请求 /draft/models；
// 选过模型并创建会话后顺手更新缓存里的 last，下次打开立刻预选最新一次的选择。

import { consoleKey } from './consoleHost.js';
export const DRAFT_MODELS_KEY = consoleKey('looklook.draft-models');
export const DRAFT_MODELS_TTL_MS = 10 * 60 * 1000;
const MAX_ENTRIES = 32;

export const draftModelsKey = (device, agent, profile) => `${device ?? ''}\0${agent ?? ''}\0${profile ?? ''}`;

const hasOptions = (data) => Boolean(data && Array.isArray(data.options) && data.options.length > 0);

function readStore(storage = globalThis.localStorage) {
  try {
    const raw = storage?.getItem?.(DRAFT_MODELS_KEY);
    const v = JSON.parse(raw ?? 'null');
    return v && typeof v === 'object' && !Array.isArray(v) ? v : {};
  } catch {
    return {};
  }
}

function writeStore(store, storage = globalThis.localStorage) {
  try {
    const entries = Object.entries(store);
    if (entries.length > MAX_ENTRIES) {
      entries.sort((a, b) => (b[1]?.at ?? 0) - (a[1]?.at ?? 0));
      store = Object.fromEntries(entries.slice(0, MAX_ENTRIES));
    }
    storage?.setItem?.(DRAFT_MODELS_KEY, JSON.stringify(store));
  } catch {
    /* 无痕模式或配额满：只是不缓存 */
  }
}

/**
 * 读取缓存的模型列表：返回 `{ data, fresh }` 或 `null`。
 * 只有未过期且包含非空选项时 `fresh` 为 true（空列表不拦截重新拉取）。
 */
export function readCachedDraftModels(device, agent, profile, now = Date.now(), storage = globalThis.localStorage) {
  const key = draftModelsKey(device, agent, profile);
  const entry = readStore(storage)[key];
  if (!entry || typeof entry !== 'object' || !entry.data || typeof entry.data !== 'object') return null;
  const age = now - Number(entry.at || 0);
  const fresh = age >= 0 && age < DRAFT_MODELS_TTL_MS && hasOptions(entry.data);
  return { data: entry.data, fresh };
}

/** 写入缓存（只缓存包含有效模型选项的结果，避免把临时失败/空列表写死）。 */
export function writeCachedDraftModels(device, agent, profile, data, now = Date.now(), storage = globalThis.localStorage) {
  if (!hasOptions(data)) return false;
  const store = readStore(storage);
  store[draftModelsKey(device, agent, profile)] = { at: now, data };
  writeStore(store, storage);
  return true;
}

/** 用户在新建页选了模型并开始会话：同步更新缓存里的 `last`，下次打开直接预选它。 */
export function rememberCachedDraftModel(device, agent, profile, model, effort, storage = globalThis.localStorage) {
  const key = draftModelsKey(device, agent, profile);
  const store = readStore(storage);
  const entry = store[key];
  if (!entry || typeof entry !== 'object' || !entry.data || typeof entry.data !== 'object') return false;
  const last = model || effort ? { model: model || null, effort: effort || null } : null;
  const prefix = draftModelsKey(device, agent, '');
  for (const [k, cached] of Object.entries(store)) {
    if (k === key || (entry.data.profile && k.startsWith(prefix) && cached?.data?.profile === entry.data.profile)) {
      store[k] = { ...cached, data: { ...cached.data, last } };
    }
  }
  writeStore(store, storage);
  return true;
}

// 对话设置接口不返回实际账号。默认账号和显式账号可能指向同一份配置，
// 清除该设备、工具的所有别名，让下一次新建按实际账号重新取 last。
export function invalidateDraftModels(device, agent, storage = globalThis.localStorage) {
  const store = readStore(storage);
  const prefix = draftModelsKey(device, agent, '');
  const keys = Object.keys(store).filter((key) => key.startsWith(prefix));
  if (!keys.length) return;
  for (const key of keys) delete store[key];
  writeStore(store, storage);
}

// agy 在真实会话里按最终账号读取偏好。未经手选的缓存值只用于预览。
export function firstModelPreset(agent, model, effort, pickedModel, pickedEffort) {
  if (agent === 'agy') {
    if (!pickedModel) model = '';
    if (!pickedEffort) effort = '';
  }
  return model || effort ? { agent, model, effort } : null;
}

// 合并到当前账号的表单，undefined 让旧强度在持久化时一并移除。
export function draftModelChange(agent, previous, model) {
  return agent === 'agy' && previous !== model ? { model, effort: undefined } : { model };
}
