import { useEffect, useLayoutEffect, useState } from 'react';
import { dropDraft, getDraft, putDraft } from '../files/drafts.js';
import { readForm, saveForm } from './newSessionDraft.js';

const filesScope = 'new-session';
const wrap = files => files.map((file, key) => ({ key, file }));

export function useNewSessionDraft(key, initial, legacyProject) {
  const load = (seed) => {
    const saved = seed?.saved ?? readForm(key, legacyProject);
    const form = { ...saved, ...seed?.fields };
    return {
      key, form, dirty: Boolean(seed?.fields || (legacyProject && saved.text)),
      attachments: seed?.files ? wrap(seed.files) : null,
      filesDirty: Boolean(seed?.files),
    };
  };
  const [state, setState] = useState(() => load(initial));
  // 在渲染新项目的控件前换好整份表单，避免旧值短暂出现或写进新项目。
  if (state.key !== key) setState(load());
  const update = fn => setState(prev => prev.key === key ? fn(prev) : prev);
  const { form, attachments, dirty, filesDirty } = state;
  useLayoutEffect(() => {
    if (dirty) saveForm(key, form, legacyProject);
  }, [key, form, dirty, legacyProject]);
  // File 由 IndexedDB 结构化克隆，和文件编辑草稿一样保留七天。
  useEffect(() => {
    if (attachments !== null) {
      if (filesDirty) {
        if (attachments.length) putDraft(filesScope, key, attachments.map(a => a.file));
        else dropDraft(filesScope, key);
      }
      return;
    }
    let live = true;
    getDraft(filesScope, key).then(saved => {
      if (live) update(prev => prev.attachments !== null ? prev : {
        ...prev, attachments: wrap(Array.isArray(saved?.text) ? saved.text : []),
      });
    });
    return () => { live = false; };
  }, [key, attachments, filesDirty]);
  const patch = changes => update(prev => ({
    ...prev, dirty: true, form: { ...prev.form, ...(typeof changes === 'function' ? changes(prev.form) : changes) },
  }));
  const field = name => value => patch(cur => ({
    [name]: typeof value === 'function' ? value(cur[name] ?? '') : value,
  }));
  const setFiles = value => update(prev => ({
    ...prev, filesDirty: true, attachments: typeof value === 'function' ? value(prev.attachments ?? []) : value,
  }));
  const clear = () => {
    saveForm(key, null, legacyProject);
    dropDraft(filesScope, key);
  };
  return { form, field, patch, attachments: attachments ?? [], setFiles, restoring: attachments === null, clear };
}
