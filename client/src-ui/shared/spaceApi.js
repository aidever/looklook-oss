// 云端空间接口与状态（docs/CLOUD_TEAM_ARCHITECTURE_DESIGN.md）：
// - 主站 /api/web/v1、个人远程站 Next /_ll/web/space、原远程站 /_ll/web、本机 /api/cloud；
// - 封装组织、团队、共享云机池、项目、任务、档案柜(文档/原型/备忘录)、评论、跨项目搜索、用量与 SSE 订阅；
// - 遵循「单人单队零噪音」原则：未登录或只有 1 个 1 人 1 队空间时 showSwitcher 为 false。
import { createContext, createElement, useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';

import { ApiError, apiFetch, rtcMode } from './api.js';
import { PERSONAL_SPACE } from './artifactFlow.js';
import { consoleHost, consoleKey } from './consoleHost.js';

const STORAGE_KEY = consoleKey('looklook.cloud.space');

function readCookie(name) {
  if (typeof document === 'undefined') return '';
  return (
    document.cookie
      .split(';')
      .map((s) => s.trim())
      .find((s) => s.startsWith(`${name}=`))
      ?.slice(name.length + 1) ?? ''
  );
}

function readCsrf() {
  return readCookie('__Host-ll_csrf') || readCookie('ll_csrf');
}

/** 按宿主环境决定云端空间 API 前缀。 */
export function resolveSpaceBase(env = {}) {
  const isRtc = env.rtcMode ?? rtcMode;
  if (isRtc) return (env.next ?? consoleHost.base) ? PERSONAL_SPACE : '/_ll/web';
  const host = env.hostname ?? (typeof location !== 'undefined' ? location.hostname : '');
  const pathname = env.pathname ?? (typeof location !== 'undefined' ? location.pathname : '');
  if (/^(?:org|u)--/i.test(host)) return '/_ll/web';
  const csrf = env.csrf ?? readCsrf();
  const isLocalHost = !host || host === 'localhost' || host === '127.0.0.1' || host === '[::1]';
  if (pathname.startsWith('/o/') || (csrf && !isLocalHost)) return '/api/web/v1';
  return '/api/cloud';
}

export const SPACE_BASE = resolveSpaceBase();
export const personalSpace = SPACE_BASE === PERSONAL_SPACE;

// Use only the authenticated site's parent origin for team management.
export function mainSpaceLink(origin, org, team, site = location) {
  if (!origin) return '';
  try {
    const url = new URL(origin);
    if (url.origin !== origin || url.protocol !== site.protocol || url.port !== site.port ||
        site.hostname.split('.').slice(1).join('.') !== url.hostname || !['http:', 'https:'].includes(url.protocol)) return '';
    const target = (row) => {
      const id = row?.public_id || row?.id || row?.slug;
      if (typeof id !== 'string' || !/^[A-Za-z0-9_-]{1,128}$/.test(id)) throw Error('Invalid space');
      return id;
    };
    return origin + '/o' + (org ? '/' + target(org) + (team ? '/t/' + target(team) : '') : '');
  } catch { return ''; }
}

async function request(method, path, body, { signal, base = SPACE_BASE } = {}) {
  const headers = { Accept: 'application/json' };
  if (method !== 'GET') {
    if (base === '/api/web/v1') {
      const csrf = readCsrf();
      if (csrf) headers['X-LL-CSRF'] = csrf;
    } else {
      headers['X-Looklook-Client'] = '1';
    }
  }
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const payload = body === undefined ? undefined : JSON.stringify(body);
  let res;
  try {
    res =
      base === '/api/cloud'
        ? await apiFetch(`${base}${path}`, { method, headers, body: payload, signal })
        : await fetch(`${base}${path}`, { method, headers, credentials: 'same-origin', cache: 'no-store', body: payload, signal });
  } catch (err) {
    if (err?.name === 'AbortError') throw err;
    throw new ApiError(0, base === '/api/cloud' ? 'CLIENT_UNREACHABLE' : 'NETWORK');
  }
  if (res.status === 204 || res.status === 202) return null;
  const data = await res.json().catch(() => null);
  if (!res.ok) {
    const e = data?.error ?? {};
    throw new ApiError(res.status, e.code ?? 'INTERNAL', e.params ?? {});
  }
  return data;
}

const enc = (v) => encodeURIComponent(String(v ?? ''));
const qs = (params = {}) => {
  const sp = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== null && v !== '') sp.set(k, String(v));
  }
  const s = sp.toString();
  return s ? `?${s}` : '';
};

function workError(e) {
  if (e.status === 409) {
    const reason = e.params?.reason;
    if (reason === 'no_available_device') throw new ApiError(409, 'WORK_NO_DEVICE');
    if (reason === 'project_changed' || reason === 'work_changed') throw new ApiError(409, 'WORK_CHANGED');
  }
  throw e;
}

// The selection identifies the revision seen by the author, including scope.
export function projectChoice(project) {
  return JSON.stringify([project.public_id || project.id, project.version]);
}

export function validRevision(version) {
  return Number.isSafeInteger(version) && version > 0;
}

// Match OrgAuth: a bare numeric ID includes member writes. Objects need
// an explicit 'write'. Old public IDs and 'edit' must never gain access
// simply because someone saved a different field.
export function teamGrants(entries) {
  const grants = new Map();
  if (!Array.isArray(entries)) return [];
  for (const item of entries) {
    const legacy = Number.isSafeInteger(item);
    const id = legacy ? item : item?.team_id;
    if (typeof id !== 'string' && !Number.isSafeInteger(id)) continue;
    if (!/^[1-9][0-9]*$/.test(String(id))) continue;
    const team = String(id);
    if (grants.get(team) !== 'write') grants.set(team, legacy || item.permission === 'write' ? 'write' : 'read');
  }
  return Array.from(grants, ([team_id, permission]) => ({ team_id, permission }));
}

export function expandsAccess(previous, visibility, grants) {
  const before = previous.visibility;
  if (visibility === 'private') return false;
  if (before === 'private' || (before === 'team' && visibility === 'org')) return true;
  const saved = new Map(previous.shared_teams.map((x) => [x.team_id, x.permission]));
  return grants.some((x) => x.permission === 'write'
    ? saved.get(x.team_id) !== 'write' : before !== 'org' && !saved.has(x.team_id));
}

export const spaceApi = {
  base: SPACE_BASE,
  // 组织与团队
  listOrgs: (opts) => request('GET', '/orgs', undefined, opts),
  createOrg: (body) => request('POST', '/orgs', body),
  getOrg: (org, opts) => request('GET', `/orgs/${enc(org)}`, undefined, opts),
  updateOrg: (org, body) => request('PATCH', `/orgs/${enc(org)}`, body),
  listTeams: (org, opts) => request('GET', `/orgs/${enc(org)}/teams`, undefined, opts),
  createTeam: (org, body) => request('POST', `/orgs/${enc(org)}/teams`, body),
  updateTeam: (org, team, body) => request('PATCH', `/orgs/${enc(org)}/teams/${enc(team)}`, body),
  deleteTeam: (org, team) => request('DELETE', `/orgs/${enc(org)}/teams/${enc(team)}`),

  // 成员与邀请
  listMembers: (org, opts) => request('GET', `/orgs/${enc(org)}/members`, undefined, opts),
  updateMemberRole: (org, userId, role) => request('PATCH', `/orgs/${enc(org)}/members/${enc(userId)}`, { role }),
  removeMember: (org, userId) => request('DELETE', `/orgs/${enc(org)}/members/${enc(userId)}`),
  createInvite: (org, body) => request('POST', `/orgs/${enc(org)}/invites`, body),
  revokeInvite: (org, id) => request('DELETE', `/orgs/${enc(org)}/invites/${enc(id)}`),
  addTeamMember: (org, team, body) => request('POST', `/orgs/${enc(org)}/teams/${enc(team)}/members`, body),
  removeTeamMember: (org, team, userId) => request('DELETE', `/orgs/${enc(org)}/teams/${enc(team)}/members/${enc(userId)}`),

  // 共享云机池
  listNodes: (org, opts) => request('GET', `/orgs/${enc(org)}/nodes`, undefined, opts),
  createNodeKey: (org, body) =>
    request('POST', `/orgs/${enc(org)}/nodes/install-keys`, {
      note: body?.note ?? body?.label ?? '',
      hours: body?.hours,
      uses: body?.uses,
    }),
  updateNode: (org, nodeId, body) => request('PATCH', `/orgs/${enc(org)}/nodes/${enc(nodeId)}`, body),
  revokeNode: (org, nodeId) => request('DELETE', `/orgs/${enc(org)}/nodes/${enc(nodeId)}`),

  // 项目与统一「分享与权限」
  listProjects: (org, params, opts) => request('GET', `/orgs/${enc(org)}/projects${qs(params)}`, undefined, opts),
  createProject: async (org, body) => {
    const item = await request('POST', `/orgs/${enc(org)}/projects`, body);
    if (!item?.id || item.visibility !== (body?.visibility ?? 'private')) throw new ApiError(0, 'WORK_RESULT_UNKNOWN');
    return item;
  },
  getProject: (org, project, opts) => request('GET', `/orgs/${enc(org)}/projects/${enc(project)}`, undefined, opts),
  updateProject: (org, project, body) => request('PATCH', `/orgs/${enc(org)}/projects/${enc(project)}`, body),
  deleteProject: (org, project) => request('DELETE', `/orgs/${enc(org)}/projects/${enc(project)}`),
  getProjectAccess: (org, project, opts) =>
    request('GET', `/orgs/${enc(org)}/projects`, undefined, opts).then((r) => {
      const hit = (r?.items ?? []).find((p) => String(p.id) === String(project) || String(p.numeric_id) === String(project));
      if (!hit || !validRevision(hit.version) || !['private','team','org'].includes(hit.visibility)) {
        throw new ApiError(409, 'WORK_CHANGED');
      }
      return { visibility: hit.visibility, shared_teams: teamGrants(hit.shared_teams), version: hit.version };
    }),
  saveProjectAccess: async (org, project, body) => {
    if (!validRevision(body?.version)) throw new ApiError(409, 'WORK_CHANGED');
    const result = await request('PATCH', `/orgs/${enc(org)}/projects/${enc(project)}`, body)
      .catch((e) => { if (e.status === 409) throw new ApiError(409, 'WORK_CHANGED'); throw e; });
    if (!result?.ok || result.version !== body.version + 1) throw new ApiError(0, 'WORK_RESULT_UNKNOWN');
    return result;
  },
  addProjectGuest: (org, project, body) =>
    request('POST', `/orgs/${enc(org)}/artifacts/${enc(project)}/shares`, {
      permission: body?.permission ?? 'view',
      hours: (Number(body?.ttl_days) || 30) * 24,
      email: body?.email,
    }),
  revokeProjectAccess: (org, project, linkId) => request('DELETE', `/orgs/${enc(org)}/projects/${enc(project)}/access/${enc(linkId)}`),

  // 任务看板与全公司「我的待办」
  listMyTodos: (org, opts) =>
    request('GET', `/orgs/${enc(org)}/my-work`, undefined, opts).then((r) => ({
      items: Array.isArray(r?.tasks) ? r.tasks : [],
      questions: Array.isArray(r?.questions) ? r.questions : [],
    })),
  listTasks: (org, params, opts) => request('GET', `/orgs/${enc(org)}/tasks${qs(params)}`, undefined, opts),
  createTask: async (org, body) => {
    const item = await request('POST', `/orgs/${enc(org)}/tasks`, body).catch(workError);
    if (!item?.id || (!body?.project_id && item.visibility !== 'private')) throw new ApiError(0, 'WORK_RESULT_UNKNOWN');
    return item;
  },
  updateTask: (org, task, body) => request('PATCH', `/orgs/${enc(org)}/tasks/${enc(task)}`, body),
  approveTask: (org, task) => request('PATCH', `/orgs/${enc(org)}/tasks/${enc(task)}`, { status: 'done' }),
  rejectTask: async (org, task, body) => {
    await request('PATCH', `/orgs/${enc(org)}/tasks/${enc(task)}`, { status: 'todo' });
    if (body?.note) {
      await request('POST', `/orgs/${enc(org)}/comments`, { task_id: String(task), kind: 'review', body: body.note }).catch(() => {});
    }
  },
  taskTarget: async (org, task, device) => {
    const target = await request('GET', `/orgs/${enc(org)}/tasks/${enc(task)}/run-target${qs({ device_id: device })}`).catch(workError);
    if (target?.task_pub !== task || !target.device_public_id || (device && target.device_public_id !== device)) {
      throw new ApiError(409, 'WORK_CHANGED');
    }
    return target;
  },
  dispatchTask: async (org, task, body) => {
    const result = await request('POST', `/orgs/${enc(org)}/tasks/${enc(task)}/runs`, { ...body, require_device: true })
      .catch(workError);
    if (!result?.id || result.status !== 'queued' || !result.device_public_id ||
        (body?.task_version && result.task_pub !== task) ||
        (body?.device_id && result.device_public_id !== body.device_id)) throw new ApiError(0, 'WORK_RESULT_UNKNOWN');
    return result;
  },

  // 统一内容成果（文档 / 原型 / AI 备忘录 / 文件）
  publishDocument: (org, body) => request('POST', '/orgs/' + enc(org) + '/artifacts', body),
  listArtifacts: (org, params, opts) => request('GET', `/orgs/${enc(org)}/artifacts${qs(params)}`, undefined, opts),
  createArtifact: async (org, body) => {
    const created = await request('POST', `/orgs/${enc(org)}/artifacts`, {
      team_id: body?.team_id,
      project_id: body?.project_id,
      kind: body?.kind ?? 'doc',
      title: body?.title,
      visibility: body?.visibility ?? (body?.project_id ? undefined : 'private'),
      content: body?.content,
      ...(body?.meta && typeof body.meta === 'object' ? { meta: body.meta } : {}),
    });
    // 兼容只创建空条目的旧服务端。首版已保存时不要重复写入。
    if (created?.id && body?.content?.trim() && !created.version_id && !created.version?.id) {
      await request('POST', `/orgs/${enc(org)}/artifacts/${enc(created.id)}/versions`, {
        manifest: { inline: body.content },
        summary: String(body.content).slice(0, 120),
      });
    }
    return created;
  },
  getArtifact: (org, artifact, opts) => request('GET', `/orgs/${enc(org)}/artifacts/${enc(artifact)}`, undefined, opts),
  updateArtifact: (org, artifact, body) => request('PATCH', `/orgs/${enc(org)}/artifacts/${enc(artifact)}`, body),
  listArtifactVersions: (org, artifact, opts) => request('GET', `/orgs/${enc(org)}/artifacts/${enc(artifact)}/versions`, undefined, opts),
  createArtifactVersion: (org, artifact, body) => request('POST', `/orgs/${enc(org)}/artifacts/${enc(artifact)}/versions`, body),
  previewArtifact: (org, artifact, version, signal) =>
    request('GET', `/orgs/${enc(org)}/artifacts/${enc(artifact)}/versions/${enc(version)}/preview-content`, undefined, { signal }),
  approveArtifactVersion: (org, artifact, verId) => request('POST', `/orgs/${enc(org)}/artifacts/${enc(artifact)}/versions/${enc(verId)}/approve`, {}),

  // 本地内容寻址文件上传与下载
  async uploadBlob(org, file, { name, contentType, signal, base = SPACE_BASE, teamId } = {}) {
    const fileName = name ?? file?.name ?? 'file';
    const headers = {
      Accept: 'application/json',
      'Content-Type': contentType || file?.type || 'application/octet-stream',
    };
    if (base === '/api/web/v1') {
      const csrf = readCsrf();
      if (csrf) headers['X-LL-CSRF'] = csrf;
    } else {
      headers['X-Looklook-Client'] = '1';
    }
    const path = teamId || base === PERSONAL_SPACE
      ? '/files' + qs({ name: fileName, team_id: teamId, visibility: 'private' })
      : '/blobs' + qs({ name: fileName });
    const url = base + '/orgs/' + enc(org) + path;
    let res;
    try {
      res =
        base === '/api/cloud'
          ? await apiFetch(url, { method: 'POST', headers, body: file, signal })
          : await fetch(url, { method: 'POST', headers, credentials: 'same-origin', cache: 'no-store', body: file, signal });
    } catch (err) {
      if (err?.name === 'AbortError') throw err;
      throw new ApiError(0, base === '/api/cloud' ? 'CLIENT_UNREACHABLE' : 'NETWORK');
    }
    const data = await res.json().catch(() => null);
    if (!res.ok) {
      const e = data?.error ?? {};
      throw new ApiError(res.status, e.code ?? 'INTERNAL', e.params ?? {});
    }
    return data;
  },
  blobUrl: (org, sha256, name = '', base = SPACE_BASE, item) => {
    const bound = !!item || base === PERSONAL_SPACE;
    const route = bound && base !== PERSONAL_SPACE ? '/files/' : '/blobs/';
    const path = base + '/orgs/' + enc(org) + route + enc(sha256);
    if (!bound) return path + qs({ name });
    const artifact = item?.public_id || item?.id;
    const version = item?.current_version_public_id;
    return artifact && version ? path + qs({ artifact, version }) : '';
  },

  // 组织加密资产（模型密钥池等）
  listResources: (org, params, opts) => request('GET', `/orgs/${enc(org)}/resources${qs(params)}`, undefined, opts),
  createResource: (org, body) => request('POST', `/orgs/${enc(org)}/resources`, body),
  deleteResource: (org, id) => request('DELETE', `/orgs/${enc(org)}/resources/${enc(id)}`),

  // 外部渠道集成（飞书企业应用 / Git Webhook 等）
  listIntegrations: (org, opts) => request('GET', `/orgs/${enc(org)}/integrations`, undefined, opts),
  createIntegration: (org, body) => request('POST', `/orgs/${enc(org)}/integrations`, body),
  deleteIntegration: (org, id) => request('DELETE', `/orgs/${enc(org)}/integrations/${enc(id)}`),

  // 评论与批注
  listComments: (org, params, opts) => request('GET', `/orgs/${enc(org)}/comments${qs(params)}`, undefined, opts),
  createComment: (org, body) => request('POST', `/orgs/${enc(org)}/comments`, body),
  resolveComment: (org, id, status = 'resolved') => request('PATCH', `/orgs/${enc(org)}/comments/${enc(id)}`, { status }),

  // 跨项目搜索与用量对账
  search: (org, q, params = {}, opts) => request('GET', `/orgs/${enc(org)}/search${qs({ q, ...params })}`, undefined, opts),
  getUsage: (org, params, opts) => request('GET', `/orgs/${enc(org)}/usage${qs(params)}`, undefined, opts),
  updateBudget: (org, body) =>
    request('PATCH', `/orgs/${enc(org)}`, {
      quotas: {
        monthly_budget_microusd: body?.monthly_limit_microusd ?? body?.monthly_budget_microusd ?? 0,
        allow_fast_mode: body?.block_fast_mode !== undefined ? !body.block_fast_mode : Boolean(body?.allow_fast_mode),
      },
    }),

  // SSE 实时订阅（自动退避重连，避免单次断线挂死）
  subscribeEvents(org, { teamId, onEvent, onError } = {}) {
    if (typeof EventSource === 'undefined' || !org) return () => {};
    let closed = false;
    let es = null;
    let timer = null;
    let delay = 1500;
    let opened = false;
    // /events on older local proxies was reserved for device dispatches.
    // Use a separate invalidation-only route, even with a legacy gateway.
    const endpoint = personalSpace ? 'events' : 'changes';
    const url = `${SPACE_BASE}/orgs/${enc(org)}/${endpoint}${qs({ team_id: teamId })}`;
    const connect = () => {
      if (closed) return;
      try {
        es = new EventSource(url, { withCredentials: true });
      } catch (e) {
        onError?.(e);
        return;
      }
      es.onopen = () => {
        delay = 1500;
        if (opened && !closed) onEvent?.({});
        opened = true;
      };
      es.onmessage = () => { if (!closed) onEvent?.({}); };
      es.onerror = (err) => {
        onError?.(err);
        es?.close();
        es = null;
        if (!closed) {
          timer = setTimeout(connect, delay);
          delay = Math.min(delay * 2, 30000);
        }
      };
    };
    connect();
    return () => {
      closed = true;
      clearTimeout(timer);
      es?.close();
    };
  },
};

/** 渐进折叠：未登录或只有 1 个 1 人 1 队空间时返回 false（纯个人 0 噪音）。 */
export function computeShowSwitcher(orgs) {
  if (!Array.isArray(orgs) || orgs.length === 0) return false;
  if (orgs.length > 1) return true;
  const o = orgs[0];
  const teams = Array.isArray(o?.teams) ? o.teams : [];
  if (teams.length > 1) return true;
  if ((o?.member_count ?? 1) > 1) return true;
  if ((o?.shared_node_count ?? 0) > 0) return true;
  return false;
}

function readStored() {
  try {
    const raw = JSON.parse(localStorage.getItem(STORAGE_KEY) || 'null');
    if (raw && typeof raw === 'object') return raw;
  } catch {
    /* 无痕模式等：不记忆 */
  }
  return { orgId: null, teamId: null, mode: 'team' };
}

function writeStored(sel) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(sel));
  } catch {
    /* 忽略 */
  }
}

const EMPTY_SPACE = {
  ready: false,
  loading: false,
  enabled: false,
  orgs: [],
  currentOrg: null,
  currentTeam: null,
  mode: 'team',
  showSwitcher: false,
  nodes: [],
  selectTeam: () => {},
  selectTodos: () => {},
  reload: () => {},
  reloadNodes: () => {},
};

const SpaceCtx = createContext(EMPTY_SPACE);

// Keep accepting slugs saved by older clients. If the remembered team was
// removed, present a picker before exposing any other team's forms.
export function selectedSpace(orgs, selection, explicit = true) {
  const find = (rows, key) => key != null && key !== '' ? (
    rows.find((row) => row.public_id === key || String(row.id) === String(key))
      ?? rows.find((row) => row.slug === key)
  ) : null;
  const selectedOrg = find(orgs, selection.orgId);
  const currentOrg = selectedOrg || orgs[0] || null;
  const teams = currentOrg?.teams ?? [];
  const selectedTeam = find(teams, selection.teamId);
  const unavailable = Boolean(explicit && currentOrg && (
    (selection.orgId && !selectedOrg) ||
    (selection.mode !== 'todos' && selection.teamId && !selectedTeam)
  ));
  const currentTeam = unavailable ? null : selectedTeam || teams.find((row) => row.is_default) || teams[0] || null;
  return { currentOrg, currentTeam, unavailable };
}

export function SpaceProvider({ enabled = false, children }) {
  const [orgs, setOrgs] = useState([]);
  const [mainOrigin, setMainOrigin] = useState('');
  const [error, setError] = useState(null);
  const generation = useRef(0);
  const nodesGeneration = useRef(0);
  const [ready, setReady] = useState(!enabled);
  const [loading, setLoading] = useState(false);
  const [sel, setSel] = useState(readStored);
  const [nodes, setNodes] = useState([]);

  const reload = useCallback(() => {
    const turn = ++generation.current;
    if (!enabled) {
      setOrgs([]);
      setMainOrigin('');
      setNodes([]);
      setError(null);
      setLoading(false);
      setReady(true);
      return Promise.resolve([]);
    }
    setLoading(true);
    return spaceApi
      .listOrgs()
      .then((r) => {
        if (turn !== generation.current) return [];
        if (!Array.isArray(r?.items) && !Array.isArray(r)) throw new ApiError(502, 'INTERNAL');
        const items = Array.isArray(r?.items) ? r.items : Array.isArray(r) ? r : [];
        setError(null);
        setOrgs(items);
        setMainOrigin(personalSpace ? r.main_origin || '' : '');
        setReady(true);
        return items;
      })
      .catch((err) => {
        if (turn !== generation.current) return [];
        setError(err);
        setOrgs([]);
        setReady(true);
        return [];
      })
      .finally(() => { if (turn === generation.current) setLoading(false); });
  }, [enabled]);

  useEffect(() => {
    reload();
    if (!consoleHost.access || !enabled) return;
    const onReturn = () => { if (!consoleHost.access.blocked()) reload(); };
    document.addEventListener('ll-cover', onReturn);
    return () => {
      document.removeEventListener('ll-cover', onReturn);
      generation.current++;
    };
  }, [reload]);

  const { currentOrg, currentTeam, unavailable } = useMemo(
    () => selectedSpace(orgs, sel, !!consoleHost.base), [orgs, sel],
  );

  const orgKey = unavailable ? null : currentOrg?.slug || currentOrg?.public_id || currentOrg?.id || null;

  const reloadNodes = useCallback(() => {
    const turn = ++nodesGeneration.current;
    if (!enabled || !orgKey || personalSpace) {
      setNodes([]);
      return Promise.resolve([]);
    }
    return spaceApi
      .listNodes(orgKey)
      .then((r) => {
        if (turn !== nodesGeneration.current) return [];
        const items = Array.isArray(r?.items) ? r.items : Array.isArray(r) ? r : [];
        setNodes(items);
        return items;
      })
      .catch(() => {
        if (turn !== nodesGeneration.current) return [];
        setNodes([]);
        return [];
      });
  }, [enabled, orgKey]);

  useEffect(() => {
    setNodes([]);
    reloadNodes();
    return () => { nodesGeneration.current++; };
  }, [reloadNodes]);

  const selectTeam = useCallback((orgId, teamId) => {
    const next = { orgId, teamId, mode: 'team' };
    setSel(next);
    writeStored(next);
  }, []);

  const selectTodos = useCallback((orgId) => {
    const next = { orgId, teamId: null, mode: 'todos' };
    setSel(next);
    writeStored(next);
  }, []);

  const showSwitcher = enabled && (unavailable || computeShowSwitcher(orgs) ||
    (Boolean(consoleHost.base) && !!currentOrg && sel.mode === 'todos'));

  const value = useMemo(
    () => ({
      ready,
      loading,
      error,
      enabled,
      orgs,
      currentOrg,
      currentTeam,
      unavailable,
      mainLink: personalSpace && !unavailable && sel.mode !== 'todos' ? mainSpaceLink(mainOrigin, currentOrg, currentTeam) : '',
      mode: sel.mode === 'todos' ? 'todos' : 'team',
      showSwitcher,
      nodes,
      selectTeam,
      selectTodos,
      reload,
      reloadNodes,
    }),
    [ready, loading, error, enabled, orgs, mainOrigin, currentOrg, currentTeam, unavailable, sel.mode, showSwitcher, nodes, selectTeam, selectTodos, reload, reloadNodes],
  );

  return createElement(SpaceCtx.Provider, { value }, children);
}

export function useSpace() {
  return useContext(SpaceCtx);
}
