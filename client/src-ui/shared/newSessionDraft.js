import { draftRevision, getDraft, revisionOf } from '../files/drafts.js';
import { consoleKey } from './consoleHost.js';
import { validSelections } from './composerSkills.js';
// 每份表单单独保存，切换项目或工具时不会覆盖另一份。只保存手动设置，缺省值仍跟随设备。
export const formKey = (user, project, launch) => consoleKey('looklook.new-form:') + JSON.stringify([user, project, launch]);
const legacy = consoleKey('looklook.new-drafts');
const fallback = new Map();

// 一次读取把正文、附件指针和版本号绑在一起。旧草稿没有附件指针，
// null 代表这份表单明确没有附件，不能去捡另一个窗口的文件。
export function formSnapshot(key, legacyProject) {
  if (fallback.has(key)) return { ...fallback.get(key), memoryOnly: true };
  const form = {};
  try {
    const raw = localStorage.getItem(key);
    const data = JSON.parse(raw ?? 'null');
    if (data && typeof data === 'object' && !Array.isArray(data)) {
      for (const field of ['text', 'name', 'shell', 'profile', 'dir']) {
        if (typeof data[field] === 'string') form[field] = data[field];
      }
      for (const field of ['term', 'superMode', 'fullAccess', 'autoStart', 'adv']) {
        if (typeof data[field] === 'boolean') form[field] = data[field];
      }
      if (data.skills) form.skills = validSelections(data.skills);
      if (data.models && typeof data.models === 'object') form.models = data.models;
      const filesRevision = !Object.hasOwn(data, 'filesRevision') ? undefined :
        typeof data.filesRevision === 'string' && data.filesRevision ? data.filesRevision : null;
      return { form, revision: data.revision ?? raw, filesRevision };
    }
    if (legacyProject) {
      const text = JSON.parse(localStorage.getItem(legacy) ?? '{}')?.[legacyProject];
      if (typeof text === 'string' && text) form.text = text;
    }
    return { form, revision: null, filesRevision: undefined };
  } catch { return { form: {}, revision: null, filesRevision: null }; }
}

export const hasDraftContent = ({ form, filesRevision }) =>
  Boolean(filesRevision || form.text || form.name || form.skills?.length || form.shell || form.dir);
export const formRevision = key => formSnapshot(key).revision;
export const readForm = (key, legacyProject) => formSnapshot(key, legacyProject).form;
export const filesScope = 'new-session';
export const attachmentKey = (key, version) => version ? JSON.stringify([key, version]) : key;
export async function readFormFiles(key, version) {
  if (version === null) return null;
  const saved = await getDraft(filesScope, attachmentKey(key, version));
  return version && version !== revisionOf(saved) ? null : saved;
}

export function saveForm(key, form, legacyProject, revision = draftRevision(), filesRevision) {
  try {
    if (form) localStorage.setItem(key, JSON.stringify({ ...form, revision, filesRevision, at: Date.now() }));
    else localStorage.removeItem(key);
    fallback.delete(key);
  } catch {
    fallback.set(key, { form: form ?? {}, revision: form ? revision : null, filesRevision: form ? filesRevision : null });
    return false;
  }
  if (!legacyProject) return true;
  try {
    const old = JSON.parse(localStorage.getItem(legacy) ?? '{}');
    if (Object.hasOwn(old, legacyProject)) {
      delete old[legacyProject];
      localStorage.setItem(legacy, JSON.stringify(old));
    }
  } catch { /* 保留旧版草稿 */ }
  return true;
}

// A completed request owns its submitted revision, even when the other
// window's replacement happens to have the same text.
export function clearForm(key, legacyProject, submitted) {
  if (formRevision(key) !== submitted) return false;
  saveForm(key, null, legacyProject);
  return true;
}
