import { consoleHost, consoleKey } from '../shared/consoleHost.js';
// 编辑中的草稿（设计稿 §4.2）：改了没存就记在这个浏览器的 IndexedDB 里（停手 0.5 秒记一次），
// 刷新、断线、不小心关了再打开同一个文件时提示“恢复 / 丢掉”。按电脑 + 路径存，带上开始编辑时文件的修改时间；
// 存好了、丢掉了就删；7 天没动的自动清掉。IndexedDB 用不了（隐私模式等）时什么都不做。

const DB = consoleKey('ll-drafts');
const STORE = 'drafts';
const KEEP_MS = 7 * 86_400_000;
let dbp = null;

function open() {
  if (!dbp) {
    dbp = new Promise((resolve) => {
      try {
        const r = indexedDB.open(DB, 1);
        r.onupgradeneeded = () => r.result.createObjectStore(STORE);
        r.onsuccess = () => resolve(r.result);
        r.onerror = () => resolve(null);
      } catch {
        resolve(null);
      }
    });
    dbp.then((db) => db && prune(db));
  }
  return dbp;
}

function tx(db, mode, fn) {
  return new Promise((resolve) => {
    try {
      const t = db.transaction(STORE, mode);
      const req = fn(t.objectStore(STORE));
      t.oncomplete = () => resolve(req?.result);
      t.onerror = t.onabort = () => resolve(undefined);
    } catch {
      resolve(undefined);
    }
  });
}

function prune(db) {
  try {
    const t = db.transaction(STORE, 'readwrite');
    const cur = t.objectStore(STORE).openCursor();
    cur.onsuccess = () => {
      const c = cur.result;
      if (!c) return;
      if (!c.value?.at || Date.now() - c.value.at > KEEP_MS) c.delete();
      c.continue();
    };
  } catch {
    /* 清不掉下次再清 */
  }
}

const key = (device, path) => `${device || 'self'}\n${path}`;
const pending = new Map();
export const draftRevision = () => Array.from(crypto.getRandomValues(new Uint32Array(4))).join('-');
export const revisionOf = record => record?.revision ?? record?.at ?? null;
// File conversion may take longer than a later cancel or replace. Serialize
// writes per key so a late backup cannot resurrect a removed file.
function change(id, write) {
  const job = (pending.get(id) || Promise.resolve()).then(write).catch(() => false);
  pending.set(id, job);
  job.finally(() => { if (pending.get(id) === job) pending.delete(id); });
  return job;
}

/** 读草稿：`{ text, mtime, at }` 或 null */
export async function getDraft(device, path) {
  const id = key(device, path);
  await pending.get(id);
  const db = await open();
  const record = db && await tx(db, 'readonly', (s) => s.get(id));
  if (record?.filesAsBytes && consoleHost.draftFiles) {
    const value = consoleHost.draftFiles.read(record);
    return value && { ...value, revision: record.revision };
  }
  return record ?? null;
}

export async function putDraft(device, path, text, mtime, revision = draftRevision()) {
  const id = key(device, path);
  const record = { text, mtime: mtime ?? null, at: Date.now(), revision };
  return change(id, async () => {
    const db = await open();
    if (!db) return false;
    const save = async value => (await tx(db, 'readwrite', s => s.put(value, id))) === id;
    if (await save(record)) return true;
    if (consoleHost.draftFiles && Array.isArray(text)) return consoleHost.draftFiles.write(record, save);
    return false;
  });
}

// Compare and delete in the same transaction. A later edit in another tab
// must survive a delayed save, cancellation or attachment submission.
function removeVersion(store, id, revision) {
  if (revision == null) return;
  const previous = store.get(id);
  previous.onsuccess = () => {
    if (revisionOf(previous.result) === revision) store.delete(id);
  };
}

export async function dropDraft(device, path, expected) {
  const id = key(device, path);
  return change(id, async () => {
    const db = await open();
    if (db) await tx(db, 'readwrite', s => expected === undefined ? s.delete(id) : removeVersion(s, id, expected));
  });
}

// File drafts have independent records for each editor, including duplicated
// tabs (which can start with identical sessionStorage). Keep reading the old
// single-record format without migrating or replacing the user's backup.
const fileId = (id, record) => record?.owner ? [id, record.owner] : id;
export async function fileDrafts(device, path) {
  const id = key(device, path);
  await pending.get(id);
  const db = await open();
  if (!db) return [];
  const rows = await tx(db, 'readonly', store => {
    const legacy = store.get(id);
    const versions = store.getAll(IDBKeyRange.bound([id], [id, []]));
    return { get result() { return [legacy.result, ...versions.result]; } };
  });
  return (rows ?? []).filter(row => typeof row?.text === 'string' && Date.now() - row.at <= KEEP_MS)
    .sort((a, b) => b.at - a.at);
}

export function discardFileDrafts(device, path, ...records) {
  const id = key(device, path);
  return change(id, async () => {
    const db = await open();
    if (db) await tx(db, 'readwrite', store => {
      for (const record of records) {
        if (record) removeVersion(store, fileId(id, record), revisionOf(record));
      }
    });
  });
}

export function editDraft(device, path, restored) {
  const id = key(device, path);
  const owner = draftRevision();
  let last;
  return {
    write(text, mtime) {
      const record = { text, mtime: mtime ?? null, owner, revision: draftRevision(), at: Date.now() };
      last = record;
      return change(id, async () => {
        const db = await open();
        if (!db) return false;
        // Replacing a recovered version is atomic. If the write fails for
        // quota or another reason the source backup remains available.
        return !!await tx(db, 'readwrite', store => {
          const put = store.put(record, fileId(id, record));
          if (restored) removeVersion(store, fileId(id, restored), revisionOf(restored));
          return put;
        });
      });
    },
    clear() { return discardFileDrafts(device, path, last, restored); },
  };
}
