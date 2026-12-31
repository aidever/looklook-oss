import { priorResults } from './sessionFilters.js';
import { isActive } from './projectEntries.js';

/** Match only metadata already present in the authorized sidebar. Never fetch more sessions while typing. */
const norm = (v) => String(v ?? '').normalize('NFKC').toLowerCase().trim();
export function sessionQuery(value) {
  const words = norm(value).split(/\s+/u).filter(Boolean);
  if (!words.length) return null;
  const phrase = words.join(' ');
  return { words, phrase };
}

// 0: title exactly, 1: title prefix, 2: all words in title, 3: matching local fields. Null means no match.
export function sessionRank(q, title, fields) {
  if (!q) return null;
  const head = norm(title);
  if (head === q.phrase) return 0;
  if (head.startsWith(q.phrase)) return 1;
  if (q.words.every((w) => head.includes(w))) return 2;
  const all = [head, ...fields.map(norm)].join(' ');
  return q.words.every((w) => all.includes(w)) ? 3 : null;
}

export function rankListEntry(q, entry, project, deviceLabel, toolLabel) {
  const i = entry.inst;
  const c = entry.conv;
  const title = i ? i.agent_title || i.chat?.title || i.name : c?.title;
  const common = [project?.name, project?.workdir, project?.container?.name, deviceLabel, toolLabel];
  return sessionRank(q, title, i
    ? [...common, i.name, i.chat?.title, i.agent_title, i.workdir, i.container?.name, i.container?.dir, i.command, i.launch, i.tool, i.created_by_name]
    : [...common, c?.last, c?.branch, c?.agent, c?.workdir]);
}

export function orderMatches(rows) {
  return rows.slice().sort((a, b) => a.rank - b.rank || Number(!!a.m.offline) - Number(!!b.m.offline) || b.at - a.at || String(a.m.key).localeCompare(String(b.m.key)) || String(a.key).localeCompare(String(b.key)));
}

// Only unwrap an actual session route; ignore projects, drafts, tabs and query text.
export function visitedSession(path) {
  const m = /^\/(?:s|t)\/([^/?#]+)\/?(?:[?#].*)?$/u.exec(path ?? '');
  return m ? m[1] : null;
}

// Only return fields that currently narrow this list. A temporarily hidden device or team
// preference must survive a search reset, including when the account currently has one device.
export function visibleFilterReset({ status, by, multi, picked, devFilter, onlineOnly }) {
  const reset = {};
  if (status !== 'all') reset.status = 'all';
  if (by) reset.by = '';
  if (multi && picked.length) reset.devFilter = devFilter.filter((id) => !picked.includes(id));
  if (multi && onlineOnly) reset.onlineOnly = false;
  return reset;
}


// A route history contains IDs only. It is not an authorization or an instruction to start work.
export function recordSessionVisit(previous, id) {
  const result = [];
  for (const value of [id, ...(Array.isArray(previous) ? previous : [])]) {
    if (typeof value === 'string' && value && !result.includes(value)) result.push(value);
    if (result.length === 8) break;
  }
  return result;
}

// Review is for real open signals, never generic activity timestamps or mere process liveness.
export function focusSessions(items, { currentId, available, stateOf, atOf, recentIds = [], recentKeyOf = i => i.id }) {
  const review = [], working = [], later = [], read = [], visible = new Map();
  const priority = { attn: 0, failed: 1, error: 1, done: 2 };
  for (const inst of items) {
    if (!inst?.id || inst.id === currentId || inst.archived_at || visible.has(inst.id) || !available(inst)) continue;
    visible.set(inst.id, inst);
    if (inst.focus?.seen) {
      const unread = {...inst, focus:{...inst.focus,seen:false}};
      const state = stateOf(unread);
      if (['done','failed','error'].includes(state)) read.push({inst,state,at:Number(atOf(unread))||0});
    }
    for (const result of priorResults(inst,true)) {
      const row = { inst: result, state: result.chat.turn.outcome === 'failed' ? 'failed' : 'done', at: Number(atOf(result)) || 0 };
      if (result.focus.seen) { read.push(row); continue; }
      (result.focus.until ? later : review).push(row);
    }
    const state = stateOf(inst);
    if (Object.hasOwn(priority, state) || state === 'working' || state === 'background') {
      const row = { inst, state, at: Number(atOf(inst)) || 0 };
      if (inst.focus?.until && Object.hasOwn(priority, state)) later.push(row);
      else if (Object.hasOwn(priority, state)) review.push(row);
      else working.push(row);
    }
  }
  const byActivity = (a, b) => b.at - a.at || a.inst.id.localeCompare(b.inst.id);
  review.sort((a, b) => priority[a.state] - priority[b.state] ||
    (a.state === 'attn' ? a.at - b.at : 0) || byActivity(a, b));
  later.sort((a, b) => a.inst.focus.until - b.inst.focus.until);
  working.sort(byActivity);
  read.sort(byActivity);
  const wanted = new Set(recentIds);
  const matches = new Map();
  if (wanted.size) for (const inst of visible.values()) {
    const key = recentKeyOf(inst);
    if (key && wanted.has(key)) matches.set(key, inst);
  }
  const recent = recentIds.map(key => matches.get(key)).find(i => i && !i.focus?.until) || null;
  return { review, working, recent, later, read };
}

// Device IDs are opaque. Null is the single-device endpoint; undefined means no authorized target.
export function focusWarmSources(queue, sourceOf) {
  if (!queue || !sourceOf) return [];
  const sources = new Set();
  for (const row of [queue.recent, ...queue.review.map(x => x.inst), ...queue.working.map(x => x.inst), ...(queue.later ?? []).map(x => x.inst)]) {
    if (!row) continue;
    const dev = sourceOf(row.id);
    if (dev !== undefined) sources.add(dev);
    if (sources.size === 3) break;
  }
  return [...sources];
}

// Only confirmed, quiet, stopped sessions can disappear from the view. History is a separate row kind.
export function canFoldSession(i) {
  return !!i && i.running === false && i.task_alive === false && !i.archived_at && !i.error && i.busy !== true &&
    !i.chat?.pending && !['attn','ended'].includes(i.chat?.board) && !['running','tui'].includes(i.chat?.phase) && !i.chat?.background?.length;
}

// Explicit intent for one open tab only. Never repeat a stop after a timeout; uncertain means keep the tab.
export async function stopThenCloseListTab(target, { current, writable, confirm, client, close }) {
  const same = row => row?.id === target.id && !!target.createdAt && row.created_at === target.createdAt && !row.archived_at;
  const active = row => row?.running === true || row?.task_alive === true;
  const visible = () => {
    const now = current();
    return now && now.member === target.member && now.device === target.device && now.scope === target.scope &&
      same(now.row) && writable(now.row) ? now.row : null;
  };
  const sameRun = row => same(row) && active(row) && (!target.row.started_at || row.started_at === target.row.started_at);
  if (!sameRun(visible())) return 'changed';
  if (!await confirm()) return 'cancelled';
  if (!sameRun(visible())) return 'changed';
  const path = '/instances/' + encodeURIComponent(target.id);
  const read = () => client.get(path, { prio: 'view', deadline: 10000 });
  const before = await read();
  if (!sameRun(before) || !writable(before) || !sameRun(visible())) return 'changed';
  await client.post(path + '/stop', {}, { canSend: () => sameRun(visible()) });
  if (!visible()) return 'unconfirmed';
  const after = await read();
  const latest = visible();
  const restarted = latest && active(latest) && target.row.started_at && latest.started_at && latest.started_at !== target.row.started_at;
  if (!same(after) || !writable(after) || after.running !== false || after.task_alive !== false || !latest || restarted) return 'unconfirmed';
  close();
  return 'closed';
}

export function foldListRest(rest, eligible, collapsed) {
  const ids = new Set(rest.filter(r => r.kind === 'inst' && eligible(r.inst)).map(r => r.inst.id));
  return { ids, rows: collapsed && ids.size ? rest.filter(r => r.kind !== 'inst' || !ids.has(r.inst.id)) : rest };
}

// 目录和实例推送独立到达。缺项、缓存或状态冲突时，在原电脑核对后才决定是否启动。
export async function resumeBoundSession(conv, { inst, fresh, client, current }) {
  const id = conv.instance_id;
  if (!id) return null;
  const path = '/instances/' + encodeURIComponent(id);
  const agrees = typeof conv.running !== 'boolean' || conv.running === isActive(inst);
  const row = inst && fresh && agrees ? inst : await client.get(path, { prio: 'view', deadline: 10000 });
  if (row?.id !== id || !current(row) || row.archived_at || typeof row.running !== 'boolean' ||
      (inst?.created_at && inst.created_at !== row.created_at)) return null;
  if (isActive(row)) return { row, started: false };
  await client.post(path + '/start', {}, { canSend: () => current(row) });
  return { row, started: true };
}
