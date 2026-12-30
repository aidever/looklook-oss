const updated = c => Date.parse(c.updated_at) || 0;

// 每个目录使用同一个时间游标。只返回合并后的第一页；before 严格小于游标，
// 因此跨目录同一毫秒的记录必须一起返回。历史中的 workdir 用于恢复会话。
export async function readProjectHistory(get, project, { q, before, limit = q ? 200 : 50 } = {}) {
  const dirs = new Set([project.workdir, ...(project.workdirs ?? [])].filter(Boolean));
  const rows = new Map();
  const marks = {};
  let error = null;
  let done = true;
  const pending = dirs.values();
  async function read() {
    for (const workdir of pending) {
      const params = new URLSearchParams({ workdir, limit });
      if (before) params.set('before', before);
      if (q) {
        params.set('q', q);
        params.set('deep', 'true');
      }
      try {
        const page = await get(`/history?${params}`);
        if (!Array.isArray(page?.items)) throw new Error('Invalid history response');
        Object.assign(marks, page.marks);
        if (page.items.length >= limit) done = false;
        for (const c of page.items) {
          const key = `${c.agent}:${c.id}`;
          if (!rows.has(key) || updated(c) > updated(rows.get(key))) {
            rows.set(key, c.workdir ? c : { ...c, workdir });
          }
        }
      } catch (e) {
        error ??= e;
      }
    }
  }
  await Promise.all(Array.from({ length: Math.min(4, dirs.size) }, read));
  const items = [...rows.values()].sort((a, b) => updated(b) - updated(a) ||
    a.agent.localeCompare(b.agent) || a.id.localeCompare(b.id));
  if (items.length > limit) {
    const boundary = updated(items[limit - 1]);
    const end = items.findIndex(c => updated(c) < boundary);
    if (end !== -1) {
      items.length = end;
      done = false;
    }
  }
  return { items, marks, done, error };
}

// A partial page has no valid cursor. Retain the last complete page for retry,
// or show the successful folders while loading a project for the first time.
export function mergeProjectHistory(previous, page, before) {
  const prior = previous?.items ?? [];
  if (page.error) {
    const visible = prior.length ? previous : page;
    return { ...visible, error: page.error, before, done: true };
  }
  const fresh = new Set(page.items.map(c => `${c.agent}:${c.id}`));
  const known = c => fresh.has(`${c.agent}:${c.id}`);
  if (before) return { ...page, items: [...prior.filter(c => !known(c)), ...page.items] };
  // When a refresh no longer overlaps with the loaded pages, start a fresh
  // timeline instead of advancing the cursor across an unknown gap.
  if (page.done || previous?.error || !prior.some(known)) return page;
  const oldest = updated(page.items.at(-1));
  const older = prior.filter(c => !known(c) && updated(c) < oldest);
  if (!older.length) return page;
  return { ...page, items: [...page.items, ...older], done: previous.done };
}
