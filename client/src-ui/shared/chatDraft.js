import { draftRevision } from '../files/drafts.js';
import { validSelections } from './composerSkills.js';

const prefix = 'looklook.chat-draft.';
const keep = 7 * 86_400_000;
const saved = { kind: 'saved' };
const memory = { kind: 'memory' };
const empty = { text: '', skills: [] };

function parse(raw) {
  try {
    const draft = JSON.parse(raw);
    if (typeof draft?.text === 'string' && Date.now() - draft.at < keep) {
      return { text: draft.text, skills: validSelections(draft.skills) };
    }
  } catch { /* discard malformed entries */ }
  return empty;
}

function same(a, b) {
  return a.text === b.text && JSON.stringify(a.skills) === JSON.stringify(b.skills);
}

export function createChatDraftStore(storage = () => localStorage) {
  const fallback = new Map();
  function read(key) {
    try { return storage().getItem(key); }
    catch { return undefined; }
  }

  // Each composer owns the revision it opened. A failed write never advances it.
  function open(id) {
    const key = prefix + id;
    const raw = read(key);
    let pending = fallback.get(id);
    if (pending && Date.now() - pending.at >= keep) {
      fallback.delete(id);
      pending = null;
    }
    let base = pending ? pending.base : raw;
    const conflict = current => ({ kind: 'conflict', raw: current, saved: parse(current) });
    const editor = {
      key,
      ...(pending?.draft ?? parse(raw)),
      notice: pending ? (raw !== undefined && raw !== base ? conflict(raw) : memory) : saved,
      save(text, skills = [], confirmed) {
        const draft = text.trim() || skills.length ? { text, skills } : empty;
        const current = read(key);
        if (current === undefined && draft === empty && base == null && !pending) return editor.notice = saved;
        if (confirmed && current !== undefined && current === confirmed.raw) base = current;
        if (current !== undefined && current !== base) {
          if (draft !== empty && !same(draft, parse(base))) {
            pending = { draft, base, at: Date.now() };
            fallback.set(id, pending);
          } else if (pending && fallback.get(id) === pending) {
            fallback.delete(id);
            pending = null;
          }
          return editor.notice = conflict(current);
        }
        if (current !== undefined) {
          if (same(draft, parse(current))) {
            if (fallback.get(id) === pending) fallback.delete(id);
            return editor.notice = saved;
          }
          // Preserve the clear revision so an older blank page can't revive a sent draft.
          const next = JSON.stringify({ ...draft, at: Date.now(), revision: draftRevision() });
          try {
            storage().setItem(key, next);
          } catch { /* Keep the clear in memory until its revision can be saved. */ }
          const written = read(key);
          if (written === next) {
            base = next;
            if (fallback.get(id) === pending) fallback.delete(id);
            pending = null;
            return editor.notice = saved;
          }
        }
        pending = { draft, base, at: Date.now() };
        fallback.set(id, pending);
        return editor.notice = memory;
      },
      accept(notice) {
        const latest = read(key);
        if (latest === undefined || latest !== notice.raw) {
          editor.notice = latest === undefined ? memory : conflict(latest);
          return null;
        }
        base = latest;
        if (fallback.get(id) === pending) fallback.delete(id);
        pending = null;
        editor.notice = saved;
        return parse(latest);
      },
    };
    return editor;
  }

  function remove(id) {
    fallback.delete(id);
    try { storage().removeItem(prefix + id); } catch { /* already deleted on server */ }
  }
  return { open, remove };
}

export const chatDrafts = createChatDraftStore();

let swept = false;
export function sweepExpiredDrafts() {
  if (swept) return;
  swept = true;
  const run = () => {
    try {
      for (let i = localStorage.length - 1; i >= 0; i--) {
        const key = localStorage.key(i);
        if (key?.startsWith(prefix) && parse(localStorage.getItem(key)) === empty) localStorage.removeItem(key);
      }
    } catch { /* storage disabled */ }
  };
  if (typeof requestIdleCallback === 'function') requestIdleCallback(run, { timeout: 5000 });
  else setTimeout(run, 2000);
}
