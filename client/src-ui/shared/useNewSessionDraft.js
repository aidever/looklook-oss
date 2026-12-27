import { useEffect, useLayoutEffect, useState } from 'react';
import { draftRevision, dropDraft, putDraft, revisionOf } from '../files/drafts.js';
import { attachmentKey, clearForm, filesScope, formSnapshot, readFormFiles, saveForm } from './newSessionDraft.js';

const wrap = files => files.map((file, key) => ({ key, file }));
const freshFiles = files => ({
  attachments: files, filesDirty: true, filesRevision: files.length ? draftRevision() : null, filesMissing: false,
  filesBackup: files.length ? 'saving' : null,
});

// A second window may still be sending the snapshot we loaded. Fork its files
// once on the first local edit. Subsequent keystrokes keep that reference.
function edit(prev, changes) {
  const copy = !prev.filesDirty && prev.attachments?.length ? freshFiles(prev.attachments) : null;
  return { ...prev, ...copy, ...changes, dirty: true, revision: draftRevision() };
}

export function useNewSessionDraft(key, initial, legacyProject) {
  const load = seed => {
    const saved = seed?.saved ?? formSnapshot(key, legacyProject);
    const form = { ...saved.form, ...seed?.fields };
    const dirty = Boolean(seed?.fields || seed?.files || (legacyProject && saved.form.text && saved.revision === null));
    return {
      key, form, dirty, revision: dirty ? draftRevision() : saved.revision,
      memoryOnly: Boolean(saved.memoryOnly),
      filesRevision: saved.filesRevision, filesDirty: false, filesMissing: false,
      attachments: saved.filesRevision === null ? [] : null,
      ...(seed?.files ? freshFiles(wrap(seed.files)) : null),
    };
  };
  const [state, setState] = useState(() => load(initial));
  // 在渲染新项目的控件前换好整份表单，避免旧值短暂出现或写进新项目。
  if (state.key !== key) setState(load());
  const update = fn => setState(prev => prev.key === key ? fn(prev) : prev);
  const { form, attachments, dirty, filesDirty, revision, filesRevision, filesMissing } = state;
  useLayoutEffect(() => {
    if (state.key !== key || !filesDirty || !filesRevision || !attachments?.length) return;
    // The card is already visible, but WebKit may still be retrying a
    // rejected File write as bytes. Only mark this selection as saved
    // when its own transaction has committed.
    let live = true;
    putDraft(filesScope, attachmentKey(key, filesRevision), attachments.map(a => a.file), null, filesRevision)
      .then(ok => {
        if (live) update(prev => prev.filesRevision === filesRevision
          ? { ...prev, filesBackup: ok ? 'ready' : 'failed' } : prev);
      });
    return () => { live = false; };
  }, [key, state.key, attachments, filesDirty, filesRevision]);
  useLayoutEffect(() => {
    if (state.key !== key || !dirty) return;
    const memoryOnly = !saveForm(key, form, legacyProject, revision, filesRevision);
    if (state.memoryOnly !== memoryOnly) update(prev => prev.revision === revision
      ? { ...prev, memoryOnly } : prev);
  }, [key, form, dirty, legacyProject, revision, filesRevision, state.key]);
  useEffect(() => {
    if (attachments !== null) return;
    let live = true;
    readFormFiles(key, filesRevision).then(saved => {
      if (!live) return;
      const files = wrap(Array.isArray(saved?.text) ? saved.text : []);
      update(prev => {
        if (prev.attachments !== null || prev.filesRevision !== filesRevision) return prev;
        const missing = Boolean(filesRevision && !files.length);
        const restored = {
          ...prev, attachments: files, filesMissing: missing,
          filesRevision: filesRevision ?? (files.length ? undefined : null),
          legacyVersion: filesRevision === undefined ? revisionOf(saved) : null,
        };
        // Text typed while IndexedDB was loading is already in prev.form.
        return prev.dirty && files.length ? { ...restored, ...freshFiles(files) } : restored;
      });
    });
    return () => { live = false; };
  }, [key, attachments, filesRevision]);
  const patch = changes => update(prev => edit(prev, {
    form: { ...prev.form, ...(typeof changes === 'function' ? changes(prev.form) : changes) },
  }));
  const field = name => value => patch(cur => ({
    [name]: typeof value === 'function' ? value(cur[name] ?? '') : value,
  }));
  const setFiles = value => update(prev => {
    const next = typeof value === 'function' ? value(prev.attachments ?? []) : value;
    return edit(prev, freshFiles(next));
  });
  const clear = () => {
    const cleared = clearForm(key, legacyProject, revision);
    if (filesRevision && (cleared || formSnapshot(key).filesRevision !== filesRevision)) {
      dropDraft(filesScope, attachmentKey(key, filesRevision), filesRevision);
    }
    if (state.legacyVersion) dropDraft(filesScope, key, state.legacyVersion);
  };
  const backup = state.memoryOnly ? 'memory' : state.filesBackup;
  return { form, field, patch, attachments: attachments ?? [], setFiles, restoring: attachments === null, filesMissing, backup, clear };
}
