import { consoleKey } from './consoleHost.js';
// Unified device scope helpers: maps the sidebar/workspace scope ('all' | deviceId),
// migrates legacy looklook.devfilter arrays cleanly, and resolves assistant & draft targets.

export const SCOPE_KEY = consoleKey('looklook.devscope');
export const LEGACY_FILTER_KEY = consoleKey('looklook.devfilter');

/** Read persisted scope ('all' | deviceId), migrating legacy single-device devfilter when unset. */
export function readStoredScope(storage) {
  if (!storage) return 'all';
  try {
    const raw = storage.getItem(SCOPE_KEY);
    if (raw) {
      if (raw === 'all') return 'all';
      try {
        const parsed = JSON.parse(raw);
        if (typeof parsed === 'string' && parsed) return parsed;
      } catch {
        return raw;
      }
    }
    const legacy = JSON.parse(storage.getItem(LEGACY_FILTER_KEY) ?? 'null');
    if (Array.isArray(legacy) && legacy.length === 1 && typeof legacy[0] === 'string' && legacy[0]) {
      return legacy[0];
    }
    if (typeof legacy === 'string' && legacy && legacy !== 'all') {
      return legacy;
    }
  } catch {
    /* ignore storage errors */
  }
  return 'all';
}

export function writeStoredScope(storage, scope) {
  if (!storage) return;
  try {
    const v = typeof scope === 'string' && scope && scope !== 'all' ? scope : 'all';
    storage.setItem(SCOPE_KEY, v);
  } catch {
    /* ignore storage errors */
  }
}

/** Resolve effective scope against currently available devices. */
export function resolveDeviceScope({ multi, localOnly, pinned, def, items = [], want = 'all' }) {
  if (localOnly) return pinned ?? def ?? 'all';
  if (!multi) return def ?? items[0]?.id ?? 'all';
  if (want && want !== 'all' && items.some((d) => d.id === want)) return want;
  return 'all';
}

// Stored project lists use null for a single computer. Explicit deep links
// still identify a computer, even when the device picker is hidden.
export function pathDevice({ multi, def, pinned, items = [], selected }, requested) {
  if (!requested) return { device: multi ? selected ?? null : null };
  if (multi) {
    const match = items.find(item => item.id === requested);
    return match ? { device: requested, offline: match.online === false } : { blocked: true };
  }
  const only = pinned ?? def ?? (items.length === 1 ? items[0].id : null);
  return only === requested ? { device: null } : { blocked: true };
}

/** Resolve which device the Assistant should target given unified scope + explicit preference. */
export function resolveAssistantDevice({ multi, pinned, selected, def, scope, items = [], want = null }) {
  if (!multi) return pinned ?? selected ?? null;
  if (scope && scope !== 'all' && items.some((d) => d.id === scope)) return scope;
  if (want && items.some((d) => d.id === want)) return want;
  const online = items.filter((d) => d.online);
  return selected ?? def ?? online[0]?.id ?? items[0]?.id ?? null;
}

/** Pick default project/device for a new Draft session honoring unified scope. */
export function pickDraftDefault({ projects = [], multi, scope, selected }) {
  const scoped = multi && scope && scope !== 'all' ? scope : null;
  const pool = scoped ? projects.filter((p) => p.device === scoped) : projects;
  // 侧栏的置顶顺序不代表项目最近使用时间，相同时间保留列表顺序。
  const recent = (p) => Math.max(p.used ?? 0, p.convAt ?? 0);
  const firstProject = pool.reduce((best, p) =>
    !p.offline && (!best || recent(p) > recent(best)) ? p : best, null);
  const device = firstProject ? firstProject.device : scoped ?? (multi ? selected : null);
  return { firstProject, device };
}

export function resolveDraftTarget({ want = {}, ...context }) {
  // Explicit "new chat" must never inherit a recently active repository or container.
  if (want.quick && !want.workdir && !want.container) {
    const { multi, scope, selected } = context;
    const target = multi ? (scope && scope !== 'all' ? scope : selected) : null;
    return { device: want.device === undefined ? target : want.device, workdir: '', container: null, quick: true };
  }
  const { firstProject, device } = pickDraftDefault(context);
  const implicit = want.device === undefined && want.workdir === undefined && want.container === undefined;
  const project = implicit ? firstProject : null;
  return {
    device: want.device === undefined ? device : want.device,
    workdir: want.workdir ?? (project && !project.container ? project.workdir : ''),
    container: want.container ?? project?.container ?? null,
  };
}
