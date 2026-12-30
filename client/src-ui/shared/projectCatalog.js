/** 比较文件夹用：去掉末尾的分隔符；Windows 路径（`C:\…`）不分大小写、`/` 和 `\` 一样（同客户端 history.rs 的 dir_key）。 */
export function dirKey(p) {
  const s = /^[a-z]:[\\/]/i.test(p ?? '') || (p ?? '').includes('\\') ? p.replace(/\//g, '\\').toLowerCase() : p ?? '';
  return s.replace(/[\\/]+$/, '');
}

// Each index belongs to one device. Never use a checkout name or Git remote as identity.
export function projectIndex(entries, locallyPinned = () => false) {
  const byId = new Map();
  const byPath = new Map();
  const projects = [];
  for (const p of entries) {
    if (p.parent_id) continue;
    const workspaces = p.workspaces ?? [];
    const status = workspaces.find(w => w.workdir === p.workdir)?.status ?? 'unknown';
    if (p.legacy && status === 'missing' && !p.pinned && !locallyPinned(p.workdir)) continue;
    const workdirs = [...new Set([p.workdir, ...workspaces.map(w => w.workdir)])];
    const project = { ...p, workdirs, status };
    projects.push(project);
    for (const w of workspaces) byId.set(w.id, project);
    for (const path of workdirs) byPath.set(dirKey(path), project);
  }
  return { projects, resolve: (path, id) => byId.get(id) ?? byPath.get(dirKey(path)) };
}

export function projectHistory(project, folders) {
  const dirs = new Set((project.workdirs ?? [project.workdir]).map(dirKey));
  const items = [];
  const counts = {};
  let total = 0;
  for (const f of folders ?? []) {
    if (!dirs.has(dirKey(f.workdir))) continue;
    total += f.total;
    for (const [agent,n] of Object.entries(f.counts ?? {})) counts[agent] = (counts[agent] ?? 0) + n;
    for (const c of f.items) items.push(c.workdir ? c : { ...c, workdir: f.workdir });
  }
  return { items, total, counts };
}

export function touchExisting(entries, path, patch) {
  const owner = projectIndex(entries).resolve(path);
  if (!owner) return entries;
  return entries.map(p => p.workdir === owner.workdir ? { ...p, ...patch } : p);
}

export function removeFromCatalog(entries, path) {
  const id = entries.find(p => p.workdir === path)?.id;
  return entries.filter(p => p.workdir !== path && (!id || p.parent_id !== id));
}
