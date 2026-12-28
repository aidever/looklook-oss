import { ensureProjectFolder } from './projectFolder.js';
import { consoleHost, consoleKey } from './consoleHost.js';
import { useToast } from './ui.jsx';
import { useTranslation } from 'react-i18next';
import { errorText } from './i18n.js';
import { sessionSources, sessionState } from './sessionFilters.js';
// 会话数据：所有电脑上的会话（终端）和项目，侧栏、开始页、会话页共用，每 5 秒刷新一次。
// 项目 = 某台电脑上的一个文件夹（或某个 Docker 容器里的目录）：那台电脑上记着的（GET/PUT /api/projects，上次用的类型和“高级”选项）
// 加上从会话的文件夹推出来的。离线的电脑拿不到列表，用上一次看到的（记在浏览器里）灰着显示。
// 每个项目还带着这个文件夹里以前的对话（GET /history/folders：各工具多少个、最近 FOLDER_PER 个），侧栏里和会话合在一起列。
// 顺序：按你最近一次在会话里输入（发消息、在终端里打字）的时间——不按 AI 输出的时间，否则它在后台一输出列表就跳。
// 在运行、等你处理靠状态点和“等你处理”分区显出来，不抢位置。
// 打开的会话在顶部排成标签（tabs，按打开的先后，可以拖动），最近看过的几个在后台保持连接（recent）。
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';

import { projectWriter } from './projectWriter.js';
import { tabCatalogState, restoreBatchOrder } from './tabMenu.js';
import { api, ApiError, deviceApi, deviceTransport, rememberTerminals, rtcMode, selectedDevice, setLiveOwners, terminalDevice } from './api.js';
import { deviceConn, isOnline, useConn } from './conn.js';
import { can, useMeState } from './me.jsx';
import { useLinks } from './paths.jsx';
import { forgetInstances, knownInstance, rememberFolders, rememberInstances, snapFolders, snapFoldersEntry, snapInstances, snapInstancesEntry } from './snapshot.js';
import { subscribe } from './subscribe.js';
import { useDevices } from './devices.jsx';
import { useTabPrefs } from './tabPrefs.js';
import { isLocalPinned, LOCAL_PINS_KEY, readLocalPins, setLocalPin, useLocalProjectPin, writeLocalPins } from './projectPins.js';
import { buildProjectEntries, conversationAt, isActive, mergeDeviceGroupWithOwners } from './projectEntries.js';

const Ctx = createContext(null);

export function useSessions() {
  return useContext(Ctx);
}

const GROUP_TIMEOUT_MS = 10000;
const POLL_MS = 5000;
// 以前的对话变得慢，而且要扫记录文件：半分钟取一次（新建、接着聊之后马上取）
const FOLDERS_POLL_MS = 30000;
// 侧栏每个项目带几个以前的对话
// 侧栏按项目看时默认列 10 个，可以就地展开更多，所以多带一些（电脑端上限 20）
export const FOLDER_PER = 20;
// “最近”视图里每个项目只放最近几条未绑定到会话的历史记录
export const RECENT_CONVS = 5;
const RECENT_KEY = consoleKey('looklook.recent');
const TABS_KEY = consoleKey('looklook.tabs');
// 标签所在的电脑（会话 id → 电脑 id，单台时为 'self'）：重新打开页面后还没拿到各台的会话列表时，
// 据此判断标签的会话是不是已经删掉了
const TABDEV_KEY = consoleKey('looklook.tabdev');
// 顶部最多几个标签（再多就把最久没看的收进“最近收起”）
export const TABS_MAX = 40;
const TAB_PINNED_KEY = consoleKey('looklook.tabpinned');
const TAB_PREVIEW_KEY = consoleKey('looklook.tabpreview');
const TAB_CLOSED_KEY = consoleKey('looklook.tabclosed');
const TAB_SEEN_KEY = consoleKey('looklook.tabseen');
const TAB_CLOSED_MAX = 20;
const CACHE_KEY = consoleKey('looklook.devcache');
// 每台电脑最后一次拿到会话列表的时间：离线后显示“多久前看到的”
const SEEN_KEY = consoleKey('looklook.devseen');
const SEEN_EVERY_MS = 60000;
const seenWrote = {};
function markSeen(id) {
  const now = Date.now();
  if (now - (seenWrote[id] ?? 0) < SEEN_EVERY_MS) return;
  seenWrote[id] = now;
  writeJson(SEEN_KEY, { ...readJson(SEEN_KEY, {}), [id]: now });
}
// 后台保持连接的会话最多几个（每个都连着终端，太多会拖慢页面）
export const RECENT_MAX = 8;

function readJson(key, fallback) {
  try {
    return JSON.parse(localStorage.getItem(key) ?? 'null') ?? fallback;
  } catch {
    return fallback;
  }
}
function writeJson(key, value) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    /* 无痕模式等：只是下次不恢复 */
  }
}

/** 路径的最后一级（项目名）。 */
export function baseName(p) {
  const parts = (p ?? '').split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? p ?? '';
}

export const projectKey = (device, workdir) => `${device ?? ''}\n${workdir}`;
/** 比较文件夹用：去掉末尾的分隔符；Windows 路径（`C:\…`）不分大小写、`/` 和 `\` 一样（同客户端 history.rs 的 dir_key）。 */
export function dirKey(p) {
  const s = /^[a-z]:[\\/]/i.test(p ?? '') || (p ?? '').includes('\\') ? p.replace(/\//g, '\\').toLowerCase() : p ?? '';
  return s.replace(/[\\/]+$/, '');
}
const ts = (s) => Date.parse(s || '') || 0;
/** 会话最近一次有动静的时间（毫秒）。 */
export const lastUsed = (i) => Math.max(ts(i.last_activity_at), ts(i.started_at), ts(i.created_at));
/** 会话启动的时间（毫秒），排序用：运行时不会变。 */
export const startedAt = (i) => ts(i.started_at) || ts(i.created_at);
/** 会话在运行（终端或后台任务还在）。 */
export { isActive };
/**
 * 你最近一次在这个会话里输入的时间（毫秒），列表排序、行上的时间都用它：发消息、编辑重发、回答确认、停下，
 * 终端里打字、粘贴（电脑端记的 `input_at`，见 instances.rs 的 note_input）。AI 在后台输出、做完一轮都不算，
 * 列表不会因为它跳。没记过时（旧版客户端、升级前的会话）：对话界面用最近一轮开始的时间（那是你发消息的时候），
 * 终端用 tmux 记的最近操作（按键、点进去），都不早于启动时间。
 */
export const inputAt = (i) => {
  const own = ts(i.input_at);
  const old = i.chat ? i.chat.turn?.started_at ?? 0 : ts(i.last_activity_at);
  return Math.max(own || old, startedAt(i));
};
/** 会话列表的顺序：你最近用过的在前（不按在不在运行、不按 AI 最近输出）。 */
export const bySessionOrder = (a, b) => inputAt(b) - inputAt(a);
/** 会话显示的名字：agent 自己的会话名为主，其次对话标题，没有时用会话名。 */
export const sessionTitle = (i) => i?.agent_title || i?.chat?.title || i?.name || '';
/**
 * 给对话会话改名（对话的标题跟会话名一起改，见电脑端 Chat::rename）：弹出输入框，改好返回新名字，取消返回 null。
 * confirm 是 useConfirm()，client 是这个会话所在电脑的 api。
 */
export async function renameSession({ id, current, client, confirm, t, toast }) {
  const name = await confirm({ title: t('instance.rename_title'), body: t('instance.rename_hint'), confirm: t('action.save'), input: { value: current ?? '', maxLength: 200 } });
  if (!name || name === current) return null;
  await client.post(`/instances/${id}/chat/rename`, { name });
  toast(t('instance.renamed'));
  return name;
}
/** 图标用的类型：现在在跑的 AI 工具（普通终端里手动起的 claude、codex 也算，电脑端 session_probe.rs 认的），否则会话的类型 */
export const sessionLaunch = (i) => (i?.launch === 'agy' && i?.chat_ui ? 'agy' : i?.tool || i?.launch);
/**
 * 会话是怎么用这个 AI 工具的：'chat' 对话界面、'term' 在终端里跑（手动起的、没开对话界面的）；
 * 不是 AI 工具（普通终端、自定义命令）为 null。同一个工具两种用法图标一样，靠这个加角标区分。
 */
export function sessionMode(i) {
  if (!i) return null;
  if (i.launch === 'agy' && i.chat_ui) return 'chat';
  const l = sessionLaunch(i);
  if (!['claude', 'codex', 'agy'].includes(l)) return null;
  return ['claude', 'codex', 'agy'].includes(i.launch) && i.chat_ui && l === i.launch ? 'chat' : 'term';
}
/** 用户自己起的名字（和 agent 的会话名不一样时作为次要信息显示）。 */
export const customName = (i) => {
  const title = i?.agent_title || i?.chat?.title;
  return title && i.name_custom && i.name !== title ? i.name : null;
};
/** 会话的目录：容器里的会话是容器里的目录。 */
export const sessionDir = (i) => i?.container?.dir ?? i?.workdir ?? '';
/**
 * 连 SSH 主机的会话（SSH 主机页“连接”开的，终端里跑 `looklook ssh <主机>`）：{ id, name }；别的是 null。
 * 跟客户端 gateway/api.rs 的 ssh_host_of 一样认法。
 */
export function sshHostOf(i) {
  if (i?.launch !== 'custom') return null;
  const m = /\sssh\s+([A-Za-z0-9_-]{1,128})\s*$/.exec(String(i.command ?? ''));
  if (!m) return null;
  const name = String(i.name ?? '').replace(/^SSH\s*·\s*/, '') || m[1];
  return { id: m[1], name };
}
/** SSH 会话的“项目”（按连的主机分的组，见 instDir）：会话栏放在“SSH”标签下，不算在“会话”里。 */
export const isSshProject = (p) => Boolean(p?.ssh) || String(p?.workdir ?? '').startsWith('ssh://');
/** 项目用的“文件夹”键：容器里的目录带上容器名，和电脑上同名的文件夹分开；SSH 会话按连的主机分（不算在本机的主目录里） */
const instDir = (i) => {
  const h = sshHostOf(i);
  if (h) return `ssh://${h.id}`;
  return i.container ? `docker://${i.container.name}${i.container.dir}` : i.workdir;
};

/** 能接着以前的对话的工具（客户端 history.rs 的 AGENTS）。 */
export const AGENTS = ['claude', 'codex', 'agy'];
/** 项目页的地址。 */
export const projectPath = (p) => `/project?${new URLSearchParams({ d: p.device ?? '', w: p.workdir })}`;

/**
 * 项目里的会话合成一个列表：在运行的（`live`）+ 停了的终端和以前的对话（`rest`，从新到旧）。
 * 能接着以前的对话时，已有记录的已停止会话不重复列（`stopped`）。其中已计入总数但在当前页之前的
 * 会话（`paged`）仍然可以按实例名查找。还没有记录的会话、旧版客户端不能确认的会话照旧列出。
 * `count` 是一共多少个（以前的对话按总数算，不只是带着的这几个）。`convs` 不给时用项目上带着的最近几个。
 */
export function projectEntries(p, convs = p.convs) {
  return buildProjectEntries(p, convs, { agents: AGENTS, isActive, dedupeByConv, sessionConv, inputAt });
}

/** 会话现在在的那段对话（对话界面记下的会话号，其次电脑端认出来的），不知道时 null。 */
export const sessionConv = (i) => {
  const c = i?.chat?.session_id ?? i?.conv_id;
  return c ? `${sessionLaunch(i)}:${c}` : null;
};

/**
 * 几个会话接着同一段对话时只留一个（你最近用过的；有在等你处理的留那个）：打开哪个都是同样的内容，列几遍没意义。
 * 旧版本从“以前的对话”点开时，原来那个会话停着就会再开一个，之后原来的又被打开，就成了几个会话同一段对话。
 */
export function dedupeByConv(items) {
  const best = new Map();
  const rank = (i) => [sessionState(i) === 'attn' ? 1 : 0, inputAt(i)];
  for (const i of items) {
    const k = sessionConv(i);
    if (!k) continue;
    const cur = best.get(k);
    const [a, b] = [rank(i), cur && rank(cur)];
    if (!cur || a[0] > b[0] || (a[0] === b[0] && a[1] > b[1])) best.set(k, i);
  }
  return items.filter((i) => {
    const k = sessionConv(i);
    return !k || best.get(k) === i;
  });
}

/** 草稿所在的项目和侧栏里的项目是不是同一个（侧栏在这个项目最上面显示“新会话 · 草稿”）。 */
export function isDraftProject(p, at) {
  if (!at || p.device !== at.device) return false;
  return at.container ? p.container?.name === at.container.name && p.container?.dir === at.container.dir : !p.container && p.workdir === at.workdir;
}

/** 会话现在的状态：等你处理 / 正在干活 / 后台任务在跑 / 做完了（没看过）/ 出错停下（没看过）/ 运行中 / 后台运行中 / 已停止。 */
export { sessionState };

/**
 * 刚新建、先放进列表里的会话（id → 放进来的时间）。新建慢（如 agy）时，新建之前发出的轮询请求会在新建之后才返回，
 * 它的列表里还没有新会话；直接拿它覆盖会把新会话弄丢，标签显示“找不到这个终端”。
 * 所以列表返回时，请求发出之后才放进来的会话如果不在里面，先留着（等下一次请求再说）。
 */
const keepPut = (puts, items, startedAt) => {
  const now = Date.now();
  const extra = [];
  for (const [id, p] of puts) {
    if (now - p.at > 60_000) puts.delete(id);
    else if (p.at >= startedAt && !items.some((x) => x.id === id)) extra.push(p.inst);
  }
  return extra.length ? [...extra, ...items] : items;
};

/**
 * 多台电脑：分别向每台在线的电脑要会话列表，各自独立。一台卡住（超时）或出错只影响它自己那一组，
 * 其他电脑的先显示出来；同一台电脑上一次还没返回时不重复请求。
 */
function useDeviceGroups(online, key, localDef, localSeed, sources, sourcesRef) {
  // 远程打开时先用上次各台电脑的会话列表（标了 stale，不拿它判断“会话已删除”）
  const [groups, setGroups] = useState(() => {
    const out = {};
    for (const d of online || []) {
      const items = snapInstances(d.id);
      if (items) out[d.id] = { id: d.id, items, stale: true };
    }
    if (!rtcMode && localDef && Array.isArray(localSeed?.items) && !out[localDef]) {
      out[localDef] = { id: localDef, items: localSeed.items, stale: true };
    }
    return out;
  });
  const inflight = useRef(new Map());
  const revisions = useRef({});
  // 这次页面里拿到过列表的电脑：之后的刷新用后台优先级；第一次要等建连（view）
  const loaded = useRef(new Set());
  const puts = useRef({});
  const alive = useRef(true);
  const ids = useRef([]);
  ids.current = online ? online.map((d) => d.id) : [];
  const streams = useRef(new Map());
  const current = (id, source) => alive.current && sourcesRef.current.get(id) === source;
  const loadOne = (id, parent) => {
    const sourceScope = sources.get(id);
    if (parent?.aborted || !sourceScope?.online || !current(id, sourceScope)) return undefined;
    const existing = inflight.current.get(id);
    if (existing?.scope === sourceScope && !existing.parent?.aborted) return existing.done;
    const rev = revisions.current[id];
    const run = { scope: sourceScope, parent };
    inflight.current.set(id, run);
    const ctl = new AbortController();
    const cancel = () => ctl.abort();
    run.cancel = cancel;
    parent?.addEventListener('abort', cancel, { once: true });
    const timer = setTimeout(() => ctl.abort(), GROUP_TIMEOUT_MS);
    const startedAt = Date.now();
    run.done = deviceApi(id)
      .get('/instances', { prio: loaded.current.has(id) ? 'background' : 'view', deadline: GROUP_TIMEOUT_MS, signal: ctl.signal })
      .then(
        (r) => {
          if (ctl.signal.aborted || !current(id, sourceScope) || revisions.current[id] !== rev) return null;
          if (!Array.isArray(r?.items)) return { id, error: new ApiError(0, 'INVALID_RESPONSE') };
          return { id, raw: r.items };
        },
        // 超时：保留上一次拿到的列表，免得卡一下就整组消失
        (e) => ({ id, error: e?.name === 'AbortError' ? new ApiError(0, 'DEVICE_TIMEOUT') : e }),
      )
      .then((g) => {
        clearTimeout(timer);
        parent?.removeEventListener('abort', cancel);
        if (inflight.current.get(id) === run) inflight.current.delete(id);
        if (!g || !current(id, sourceScope) || parent?.aborted || revisions.current[id] !== rev) return;
        // 后台刷新遇到“还在连”：留着上一次的列表，不报错
        if (g.error?.code === 'DEVICE_CONNECTING') return;
        revisions.current[id] = {};
        if (g.error) {
          setGroups(all => ({ ...all, [id]: { ...all[id], id, items: all[id]?.items ?? [], error: g.error } }));
          return;
        }
        loaded.current.add(id);
        const items = keepPut((puts.current[id] ??= new Map()), g.raw, startedAt);
        rememberTerminals(id, items);
        rememberInstances(id, items);
        markSeen(id);
        setGroups(all => ({ ...all, [id]: { id, items, seq: (all[id]?.seq ?? 0) + 1, sourceScope, focusRows: new Set(g.raw) } }));
      });
    return run.done;
  };
  // 返回的 Promise：指定了电脑（或本机 App 默认等本机 127.0.0.1）时只等那台返回，不被其他电脑的 WebRTC 中继协商拖慢
  const reload = (targetId) => {
    const ps = ids.current.map((id) => [id, loadOne(id)]);
    const waitId = targetId ?? (!rtcMode ? localDef : null);
    if (waitId && ids.current.includes(waitId)) {
      return Promise.resolve(ps.find(([id]) => id === waitId)?.[1]);
    }
    return Promise.all(ps.map(([, p]) => p));
  };
  const putGroup = (id, inst) => {
    if (!id || !inst?.id) return;
    (puts.current[id] ??= new Map()).set(inst.id, { inst, at: Date.now() });
    setGroups((all) => {
      const cur = all[id]?.items ?? [];
      const items = [inst, ...cur.filter((x) => x.id !== inst.id)];
      return { ...all, [id]: { ...all[id], id, items } };
    });
  };
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      for (const stream of streams.current.values()) stream.stop();
      streams.current.clear();
      for (const run of inflight.current.values()) run.cancel();
      inflight.current.clear();
    };
  }, []);
  useEffect(() => {
    const curIds = ids.current;
    setGroups((all) => {
      const next = Object.fromEntries(Object.entries(all).filter(([id]) => curIds.includes(id)));
      for (const id of curIds) {
        if (!next[id]) {
          const cached = snapInstances(id);
          if (cached) {
            rememberTerminals(id, cached);
            next[id] = { id, items: cached, stale: true };
          }
        }
      }
      if (!rtcMode && localDef && curIds.includes(localDef) && Array.isArray(localSeed?.items) && !next[localDef]) {
        rememberTerminals(localDef, localSeed.items);
        next[localDef] = { id: localDef, items: localSeed.items, stale: true };
      }
      return next;
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, localDef]);
  useEffect(() => {
    // Disconnect the old reader before subscribing again. A shared SSE stream
    // can immediately replay its last event to a second subscriber.
    for (const [id, stream] of streams.current) {
      if (stream.source === sources.get(id)) continue;
      stream.stop();
      streams.current.delete(id);
      delete puts.current[id];
    }
    for (const [id, run] of inflight.current) {
      if (run.scope === sources.get(id)) continue;
      run.cancel();
      inflight.current.delete(id);
    }
    for (const [id, sourceScope] of sources) {
      if (!sourceScope.online || streams.current.has(id)) continue;
      // A resumed stream must send a snapshot even when its version is unchanged.
      const cached = loaded.current.has(id) ? null : snapInstancesEntry(id);
      let gotSnap = false, timer;
      const unsubscribe = subscribe(
        id,
        '/instances/events',
        (r, ver) => {
          if (!current(id, sourceScope) || !Array.isArray(r?.items)) return;
          gotSnap = true;
          clearTimeout(timer);
          loaded.current.add(id);
          // 推送快照前 2 秒内刚新建并 putGroup 进列表的会话继续保留，免得被在途旧快照覆盖
          const items = keepPut((puts.current[id] ??= new Map()), r.items, Date.now() - 2000);
          rememberTerminals(id, items);
          rememberInstances(id, r.items, ver);
          markSeen(id);
          revisions.current[id] = {};
          setGroups((all) => ({
            ...all,
            [id]: { id, items, seq: (all[id]?.seq ?? 0) + 1, sourceScope, focusRows: new Set(r.items) },
          }));
        },
        {
          since: cached?.ver ?? undefined,
          pollMs: POLL_MS,
          onOpen: () => {
            if (!current(id, sourceScope) || gotSnap || !cached?.ver) return;
            clearTimeout(timer);
            // The server can omit the first snapshot for an unchanged
            // version. Verify this computer, including when it is outside
            // the initial warmup budget, before enabling row actions.
            timer = setTimeout(() => {
              if (current(id, sourceScope) && !gotSnap && !loaded.current.has(id)) loadOne(id);
            }, 1500);
          },
          onError: (e) => {
            if (!current(id, sourceScope) || e?.code === 'DEVICE_CONNECTING') return;
            revisions.current[id] = {};
            const err = e?.name === 'AbortError' ? new ApiError(0, 'DEVICE_TIMEOUT') : e;
            setGroups((all) => ({
              ...all,
              [id]: { ...all[id], id, items: all[id]?.items ?? [], error: err },
            }));
          },
        },
      );
      streams.current.set(id, { source: sourceScope, stop() { clearTimeout(timer); unsubscribe(); } });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sources]);
  const sharedKey = online ? online.filter((d) => d.shared).map((d) => d.id).join(',') : '';
  const merged = useMemo(() => {
    if (!online) return null;
    const sharedIds = new Set(sharedKey ? sharedKey.split(',') : []);
    const list = ids.current.map(id => {
      const group = groups[id];
      return group?.sourceScope && group.sourceScope !== sources.get(id) ? { ...group, stale: true } : group;
    }).filter(Boolean);
    const { items, owners } = mergeDeviceGroupWithOwners(list, sharedIds);
    // 还有电脑没返回、其他电脑也都没有会话时继续显示骨架，免得先闪一下“还没有会话”；本机 App 本机已返回即可直接显示
    const settled = items.length > 0 || list.length === ids.current.length || Boolean(!rtcMode && localDef && groups[localDef]);
    return settled ? { items, owners, groups: Object.fromEntries(list.map(g => [g.id, g])) } : null;
    // eslint-disable-next-line react-hooks/exhaustive-deps -- key/sharedKey 已覆盖 online 列表变化
  }, [Boolean(online), key, sharedKey, groups, localDef, sources]);
  if (!online) return [null, reload, putGroup, loadOne];
  return [merged, reload, putGroup, loadOne];
}

/** 只有一台电脑（或本机 / 局域网打开）时的会话列表。 */
function useSingle(enabled, sourceScope, scopeRef) {
  // 远程打开时先用上次的会话列表（标了 stale：拿它判断“会话已删除”会误关标签，见 gone）
  const [state, setState] = useState(() => {
    const snap = enabled ? snapInstances('self') : null;
    return { data: snap ? { items: snap, stale: true } : null, error: null };
  });
  const inflight = useRef(null);
  const revisions = useRef(0);
  const confirmed = useRef(null);
  const puts = useRef(new Map());
  const reload = (parent) => {
    if (!enabled || parent?.aborted) return undefined;
    if (inflight.current?.scope === sourceScope && !inflight.current.parent?.aborted) return inflight.current.done;
    const run = { scope: sourceScope, parent };
    inflight.current = run;
    const rev = revisions.current;
    const ctl = new AbortController();
    const cancel = () => ctl.abort();
    parent?.addEventListener('abort', cancel, { once: true });
    const current = () => scopeRef.current === sourceScope && !parent?.aborted && revisions.current === rev;
    const timer = setTimeout(() => ctl.abort(), GROUP_TIMEOUT_MS);
    const startedAt = Date.now();
    run.done = api
      .get('/instances', { prio: 'background', deadline: GROUP_TIMEOUT_MS, signal: ctl.signal })
      .then(
        (r) => {
          if (!current() || ctl.signal.aborted) return;
          if (!Array.isArray(r?.items)) throw new ApiError(0, 'INVALID_RESPONSE');
          const items = keepPut(puts.current, r.items, startedAt);
          rememberTerminals('self', items);
          rememberInstances('self', items);
          confirmed.current = sourceScope;
          revisions.current++;
          setState(s => ({ data: { items, seq: (s.data?.seq ?? 0) + 1, sourceScope, focusRows: new Set(r.items) }, error: null }));
        },
      ).catch(e => {
        if (!current()) return;
        confirmed.current = null;
        revisions.current++;
        setState(s => ({ data: s.data, error: e?.name === 'AbortError' ? new ApiError(0, 'DEVICE_TIMEOUT') : e }));
      })
      .finally(() => {
        clearTimeout(timer);
        parent?.removeEventListener('abort', cancel);
        if (inflight.current === run) inflight.current = null;
      });
    return run.done;
  };
  const putSingle = (inst) => {
    if (!inst?.id) return;
    puts.current.set(inst.id, { inst, at: Date.now() });
    setState((s) => {
      const cur = s.data?.items ?? [];
      return { ...s, data: { ...s.data, items: [inst, ...cur.filter((x) => x.id !== inst.id)] } };
    });
  };
  useEffect(() => {
    // 停用（换成多台）时丢掉旧列表：再换回单台时那份已经过时，拿它判断“会话已删除”会误关标签
    if (!enabled) {
      setState({ data: null, error: null });
      return undefined;
    }
    let live = true;
    let staleTimer = null;
    let gotSnap = false;
    const cached = snapInstancesEntry('self');
    if (cached?.data) {
      rememberTerminals('self', cached.data);
      setState((s) => (s.data ? s : { data: { items: cached.data, stale: true }, error: null }));
    }
    const unsub = subscribe(
      null,
      '/instances/events',
      (r, ver) => {
        if (!live || scopeRef.current !== sourceScope || !Array.isArray(r?.items)) return;
        gotSnap = true;
        if (staleTimer !== null) {
          clearTimeout(staleTimer);
          staleTimer = null;
        }
        const items = keepPut(puts.current, r.items, Date.now() - 2000);
        rememberTerminals('self', items);
        rememberInstances('self', r.items, ver);
        confirmed.current = sourceScope;
        revisions.current++;
        setState(s => ({ data: { items, seq: (s.data?.seq ?? 0) + 1, sourceScope, focusRows: new Set(r.items) }, error: null }));
      },
      {
        since: cached?.ver ?? undefined,
        pollMs: POLL_MS,
        onOpen: () => {
          if (!live || gotSnap || !cached?.ver) return;
          if (staleTimer !== null) clearTimeout(staleTimer);
          staleTimer = setTimeout(() => {
            staleTimer = null;
            if (!live || gotSnap || scopeRef.current !== sourceScope) return;
            if (confirmed.current !== sourceScope) reload();
          }, 1500);
        },
        onError: (e) => {
          if (!live || scopeRef.current !== sourceScope) return;
          confirmed.current = null;
          revisions.current++;
          setState((s) => ({ data: s.data, error: e?.name === 'AbortError' ? new ApiError(0, 'DEVICE_TIMEOUT') : e }));
        },
      },
    );
    return () => {
      live = false;
      if (staleTimer !== null) clearTimeout(staleTimer);
      unsub();
    };
  }, [enabled, sourceScope]);
  return [state.data, state.error, reload, putSingle];
}

// 经典版和 Next 都可能有常驻窗口。每次修改都从刚读取的完整项目列表合并。
const saveProject = projectWriter();

/** 每台电脑上记着的项目。`dev` 为 null 表示不分电脑。 */
function useStoredProjects(devIds, key, actor) {
  const [store, setStore] = useState({});
  const [reads, setReads] = useState({});
  const toast = useToast();
  const {t} = useTranslation();
  const latest = useRef(new Map());
  const generation = useMemo(() => Symbol('projects'), [actor]);
  const live = useRef(null);
  useLayoutEffect(() => {
    live.current = generation;
    return () => { live.current = null; latest.current.clear(); };
  }, [generation]);
  const ticket = dev => {
    const marker = Symbol();
    latest.current.set(dev, marker);
    return () => latest.current.get(dev) === marker;
  };
  const load = dev => {
    const current = ticket(dev);
    const slot = dev ?? '';
    const finish = error => setReads(s => ({ ...s, [slot]: error ?? null }));
    return deviceApi(dev).get('/projects').then(
      r => {
        if (!current()) return;
        if (Array.isArray(r?.items)) setStore(s => ({ ...s, [slot]: r.items }));
        // A legacy gateway may have no project list. A direct path can still
        // open, but only a fresh, valid array can be used by projectWriter.
        finish(null);
      },
      error => {
        if (current()) finish([404, 405].includes(error?.status) ? null : error);
      },
    );
  };
  useEffect(() => {
    devIds.forEach(load);
    const refresh = () => { if (!document.documentElement.hasAttribute('data-next-covered')) devIds.forEach(load); };
    window.addEventListener('focus', refresh);
    return () => window.removeEventListener('focus', refresh);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, generation]);
  const save = (dev, change, { report = false, prepare } = {}) => {
    const selected = selectedDevice();
    const active = consoleHost.mutationLease?.() ?? (() => true);
    const current = () => live.current === generation && active() &&
      (dev != null || selectedDevice() === selected);
    return saveProject(dev || selected, deviceApi(dev), change, current, prepare).then(items => {
      if (!current()) throw new ApiError(409, 'INVALID_ACTOR_CAP');
      ticket(dev);
      setStore(s => ({ ...s, [dev ?? '']: items }));
      setReads(s => ({ ...s, [dev ?? '']: null }));
    }).catch(e => {
      // A lost response or a conflict warrants a read, never a second PUT.
      if (current()) load(dev);
      if (report) throw e;
      if (live.current === generation) toast(errorText(t, e), 'error');
    });
  };
  return [store, save, load, reads];
}

/**
 * 每台电脑上项目文件夹里以前的对话（只要记着的项目和会话所在的文件夹）。旧版客户端没有这个接口：当作没有。
 * `{ [电脑]: { items: [{ workdir, counts, total, updated_at, items }], persistent } }`
 */
function useFolders(devIds, key) {
  const [store, setStore] = useState(() => {
    const init = {};
    for (const dev of devIds) {
      const cached = snapFolders(dev ?? 'self');
      if (cached) init[dev ?? ''] = cached;
    }
    return init;
  });
  const ids = useRef(devIds);
  ids.current = devIds;
  const inflight = useRef(new Set());
  const load = (dev) => {
    const k = dev ?? '';
    if (inflight.current.has(k)) return;
    inflight.current.add(k);
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), GROUP_TIMEOUT_MS);
    deviceApi(dev)
      .get(`/history/folders?scope=projects&per=${FOLDER_PER}`, { prio: 'background', deadline: GROUP_TIMEOUT_MS, signal: ctl.signal })
      .then(
        (r) => {
          const next = { items: Array.isArray(r?.items) ? r.items : [], persistent: Boolean(r?.persistent), unindexed: r?.unindexed };
          rememberFolders(dev ?? 'self', next);
          setStore((s) => ({ ...s, [k]: next }));
        },
        // 出错：保留上一次的（离线、超时），没有过就当作没有（旧版客户端）
        () => setStore((s) => (s[k] ? s : { ...s, [k]: { items: [], persistent: null } })),
      )
      .finally(() => {
        clearTimeout(timer);
        inflight.current.delete(k);
      });
  };
  const reload = () => ids.current.forEach(load);
  const reloadRef = useRef(reload);
  reloadRef.current = reload;
  useEffect(() => {
    const cur = ids.current;
    if (!cur.length) return undefined;
    let live = true;
    // 先把每台电脑本地缓存的 folders 填上，切电脑秒显
    setStore((s) => {
      let changed = false;
      const next = { ...s };
      for (const dev of cur) {
        const k = dev ?? '';
        if (!next[k]) {
          const cached = snapFolders(dev ?? 'self');
          if (cached) {
            next[k] = cached;
            changed = true;
          }
        }
      }
      return changed ? next : s;
    });
    const unsubs = cur.map((dev) => {
      const k = dev ?? '';
      const cached = snapFoldersEntry(dev ?? 'self');
      return subscribe(
        dev,
        `/history/folders/events?scope=projects&per=${FOLDER_PER}`,
        (r, ver) => {
          if (!live) return;
          const next = { items: Array.isArray(r?.items) ? r.items : [], persistent: Boolean(r?.persistent), unindexed: r?.unindexed };
          rememberFolders(dev ?? 'self', next, ver);
          setStore((s) => ({ ...s, [k]: next }));
        },
        {
          since: cached?.ver ?? undefined,
          pollMs: FOLDERS_POLL_MS,
          onError: () => {
            if (!live) return;
            setStore((s) => (s[k] ? s : { ...s, [k]: { items: [], persistent: null } }));
          },
        },
      );
    });
    const onFocus = () => reloadRef.current();
    window.addEventListener('focus', onFocus);
    return () => {
      live = false;
      for (const u of unsubs) u();
      window.removeEventListener('focus', onFocus);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  return [store, reload, load];
}

/**
 * 每台在线电脑上各个项目文件夹的 git 远程地址（`POST /git/remotes`，规范后的 `host/path`）：`{ [电脑]: { [文件夹]: 地址 } }`。
 * 文件夹有变化时才重新问；旧版客户端没有这个接口，当作都没有（不合并）。
 */
function useRemotes(dirsByDev, enabled) {
  const [store, setStore] = useState({});
  // 每台电脑上次问过的文件夹：只有变了的那台再问
  const asked = useRef({});
  const sigOf = (dirs) => [...dirs].sort().join('\n');
  const sig = enabled ? Object.entries(dirsByDev).map(([d, dirs]) => `${d}=${sigOf(dirs)}`).sort().join('\t') : '';
  useEffect(() => {
    if (!sig) return;
    for (const [dev, dirs] of Object.entries(dirsByDev)) {
      const one = sigOf(dirs);
      if (!dirs.length || asked.current[dev] === one) continue;
      asked.current[dev] = one;
      deviceApi(dev)
        .post('/git/remotes', { dirs })
        .then(
          (r) => setStore((s) => ({ ...s, [dev]: r?.remotes && typeof r.remotes === 'object' ? r.remotes : {} })),
          (e) => {
            // 旧版客户端没有这个接口：不再问；网络出错下次再问
            if (e?.status !== 404 && e?.status !== 405) delete asked.current[dev];
            setStore((s) => (s[dev] ? s : { ...s, [dev]: {} }));
          },
        );
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sig]);
  return store;
}

/**
 * 多台电脑上的同一个 git 仓库（远程地址相同）合成一组：`[{ key, name, members, primary }]`，顺序跟着项目列表。
 * 每台电脑只取一个文件夹（同一台上的两份克隆各自是项目）；合不起来的项目自己一组（members 只有它）。
 * `primary` 是新建时默认用的那个：在线的里面排在最前（最近用过）的。
 */
export function groupProjects(projects, multi) {
  const groups = [];
  const byRemote = new Map();
  for (const p of projects) {
    const r = multi && !p.container ? p.remote : null;
    const g = r ? byRemote.get(r) : null;
    if (g && !g.members.some((m) => m.device === p.device)) {
      g.members.push(p);
      continue;
    }
    const ng = { key: p.key, name: p.name, remote: r, members: [p] };
    if (r && !g) byRemote.set(r, ng);
    groups.push(ng);
  }
  for (const g of groups) {
    if (g.members.length > 1) g.key = `git:${g.remote}`;
    g.primary = g.members.find((m) => !m.offline) ?? g.members[0];
  }
  return groups;
}

/**
 * 把会话和记着的项目合成项目列表：[{ key, device, workdir, name, launch, shell, full_access, auto_start, pinned, items, used, offline,
 * convs, total, counts, convAt, persistent, remote }]。
 * `remote` 是 git 远程地址（规范后的，见 groupProjects），不是仓库或不知道时为 null；离线电脑的项目 `seenAt` 是最后一次拿到那台电脑会话列表的时间（不知道时 0）。
 * `full_access` 是在这个项目里新建时选过的，没选过为 null（见 Sessions.jsx 的 fullAccessFor）。
 * `convs` 是这个文件夹里最近的几个以前的对话，`total` / `counts` 是一共多少个（各工具多少个），`convAt` 是最近一个的时间；
 * `persistent` 为 false 时那台电脑不能接着以前的对话（没有会话保持），null 是不知道（旧版客户端）。
 * 置顶的在前，再按最近用过排；项目里的会话按你最近一次输入（inputAt）。
 */
function mergeProjects({ devIds, store, items, multi, cache, onlineIds, folders, remotes, isLocalPin, localPins, defId, itemDevice }) {
  const map = new Map();
  const add = (device, workdir, extra) => {
    const key = projectKey(device, workdir);
    if (!map.has(key)) map.set(key, { key, device, workdir, name: baseName(workdir) || workdir, launch: '', shell: '', full_access: null, auto_start: false, pinned: false, items: [], used: 0, convs: [], total: 0, counts: {}, convAt: 0, persistent: null, ...extra });
    return map.get(key);
  };
  const seen = multi ? readJson(SEEN_KEY, {}) : {};
  for (const dev of devIds) {
    if (multi && !onlineIds.has(dev)) {
      // 离线的电脑：上一次看到的项目，灰着显示
      for (const p of cache[dev] ?? []) add(dev, p.workdir, { offline: true, ...(String(p.workdir).startsWith('ssh://') ? { ssh: { id: p.workdir.slice(6), name: p.name || p.workdir.slice(6) }, name: p.name || p.workdir.slice(6) } : {}), count: p.count ?? 0, used: p.used ?? 0, pinned: Boolean(p.pinned), convs: Array.isArray(p.convs) ? p.convs : [], total: p.total ?? 0, remote: typeof p.remote === 'string' ? p.remote : null, seenAt: seen[dev] ?? 0 });
      continue;
    }
    for (const p of store[dev ?? ''] ?? []) add(dev, p.workdir, { launch: p.launch, shell: p.shell, full_access: typeof p.full_access === 'boolean' ? p.full_access : null, auto_start: p.auto_start, pinned: Boolean(p.pinned), used: ts(p.used_at) });
  }
  for (const i of items) {
    const dev = multi ? (itemDevice ? itemDevice(i.id) : terminalDevice(i.id)) : null;
    const h = sshHostOf(i);
    const p = add(dev, i.quick_root || instDir(i), h ? { launch: i.launch, ssh: h, name: h.name } : i.container ? { launch: i.launch, container: i.container, name: baseName(i.container.dir) || i.container.dir } : { launch: i.launch });
    if (!i.id || !p.items.some((x) => x.id === i.id)) p.items.push(i);
  }
  const list = [...map.values()];
  for (const p of list) {
    p.items.sort(bySessionOrder);
    p.active = p.items.some(isActive);
    p.quick = p.items.some(i => i.quick_chat);
    p.used = Math.max(p.used, ...p.items.map(inputAt), 0);
    const fs = !p.offline && !p.container && !p.ssh ? folders[p.device ?? ''] : null;
    const f = fs?.items.find((x) => dirKey(x.workdir) === dirKey(p.workdir));
    if (fs) {
      p.persistent = fs.persistent;
      p.unindexed = fs.unindexed;
    }
    // 没有会话保持的电脑接不了以前的对话，就不列
    if (f && fs.persistent !== false) {
      p.convs = f.items.filter(c => !c.archived_at);
      p.total = f.total;
      p.counts = f.counts ?? {};
      // 正开在会话里的对话不算（它的记录文件跟着 AI 输出变，算进来项目就跟着跳）；那个会话按你的输入算在 used 里
      const liveIds = new Set(p.items.filter(isActive).map((i) => i.id));
      p.convAt = Math.max(0, ...p.convs.filter((c) => !(c.instance_id && liveIds.has(c.instance_id))).map(conversationAt));
    }
    if (!p.launch) p.launch = p.items[0]?.launch ?? f?.items[0]?.agent ?? 'claude';
    if (!p.offline && !p.container && !p.ssh) p.remote = remotes[p.device ?? '']?.[p.workdir] ?? null;
    if (isLocalPin?.(p.device)) p.pinned = isLocalPinned(localPins, p.device, p.workdir, defId);
  }
  // 和主流 agent 客户端一样：置顶的在前，其余按最近更新（会话或以前的对话里最新的那个），不按在不在运行
  return list.sort((a, b) => b.pinned - a.pinned || Math.max(b.used, b.convAt) - Math.max(a.used, a.convAt) || a.name.localeCompare(b.name));
}

// Per-render facade: the cache can nominate a read but cannot make a row actionable.
function focusCatalogAccess({ itemById, readable, me, multi, ownerOf, grouped, single, singleError,
                              loadedDev, devConnOk, selfId, devices, offline, scopeRef, focusScope, sourceToken, loadOne, reloadSingle }) {
  return {
    isFresh: id => {
      const row = itemById.get(id);
      if (!readable || !row || !can(me, 'read_session', row)) return false;
      const dev = ownerOf(id);
      const source = multi ? grouped?.groups?.[dev] : single;
      if (!source?.focusRows?.has(row) || source.sourceScope !== sourceToken(dev)) return false;
      return multi ? loadedDev(dev) : !single.stale && !singleError && devConnOk(selfId ?? devices.def);
    },
    focusSource: id => {
      const row = itemById.get(id);
      if (!readable || !row || !can(me, 'read_session', row) || offline(id)) return undefined;
      if (!multi) return singleError || !devConnOk(selfId ?? devices.def) ? undefined : null;
      const dev = ownerOf(id);
      const group = grouped?.groups?.[dev];
      return dev && devices.byId(dev)?.online && devConnOk(dev) && !group?.error && group?.items.includes(row) ? dev : undefined;
    },
    warmFocusSource: (dev, signal) => {
      if (!readable || scopeRef.current !== focusScope || signal.aborted) return;
      if (multi) {
        if (dev && devices.byId(dev)?.online && devConnOk(dev)) return loadOne(dev, signal);
      } else if (dev === null && devConnOk(selfId ?? devices.def)) return reloadSingle(signal);
    },
  };
}

export function SessionsProvider({ enabled, loggedIn = false, accountAllowed = true, alertsOnly = false, children }) {
  const devices = useDevices();
  const [localPins, setLocalPins] = useState(readLocalPins);
  useEffect(() => {
    const onStorage = (e) => {
      if (e.key === LOCAL_PINS_KEY) setLocalPins(readLocalPins());
    };
    window.addEventListener('storage', onStorage);
    return () => window.removeEventListener('storage', onStorage);
  }, []);
  const isLocalPin = (dev) => useLocalProjectPin({ loggedIn, device: dev, devices });
  const multi = devices.multi;
  const online = multi ? devices.items.filter((d) => d.online) : [];
  const onlineKey = online.map((d) => d.id).join(',');
  const conn = useConn();
  const connection = (dev) => deviceConn(conn, deviceTransport(dev).outer ?? dev);
  const devConnOk = (dev) => !rtcMode || isOnline(connection(dev));
  // A foreground probe keeps the existing stream. Actions still require
  // devConnOk until the peer has confirmed this connection.
  const checking = (dev) => rtcMode && connection(dev).phase === 'checking';
  const keepStream = (dev) => devConnOk(dev) || checking(dev);
  const singleOnline = !multi && keepStream(devices.pinned ?? devices.def);
  const { me, verified } = useMeState();
  const member = me?.member?.id;
  const role = me?.member?.role ?? me?.role;
  const readable = Boolean(enabled && accountAllowed && verified && member && !me.login_required);
  const projectActor = JSON.stringify([me.nextAccount ?? me.user_id ?? member, me.org_id ?? me.org?.id,
    me.team_id ?? me.team?.id, role, devices.def, devices.pinned, multi]);
  // A -> B -> A must be three different lifetimes, even if account IDs repeat.
  const focusScope = useMemo(() => Symbol('instance source'), [readable, member, projectActor, singleOnline]);
  const sourcesRef = useRef(new Map());
  const sources = sessionSources(sourcesRef.current, focusScope, enabled ? online : [], keepStream);
  useLayoutEffect(() => { sourcesRef.current = sources; }, [sources]);
  const sourceToken = (dev) => multi ? sources.get(dev) : focusScope;
  const scopeRef = useRef(focusScope);
  scopeRef.current = focusScope;
  const [single, singleError, reloadSingle, putSingle] = useSingle(enabled && !multi, focusScope, scopeRef);
  const lastSingleRef = useRef(null);
  if (single && !single.stale) lastSingleRef.current = single;
  const [grouped, reloadGroups, putGroup, loadOne] = useDeviceGroups(enabled && multi ? online : null, `${enabled}:${multi}:${onlineKey}`, devices.def, lastSingleRef.current, sources, sourcesRef);
  const data = multi ? grouped : single;
  const reload = (targetId) => (multi ? reloadGroups(targetId) : reloadSingle());
  const rememberItem = (inst, device) => {
    if (!inst?.id) return;
    const dev = device || devices.def || 'self';
    rememberTerminals(dev, [inst]);
    if (multi) putGroup(device || devices.def, inst);
    else putSingle(inst);
  };
  const reloadRef = useRef(reload);
  reloadRef.current = reload;
  useEffect(() => {
    if (!enabled) return undefined;
    const onFocus = () => reloadRef.current();
    window.addEventListener('focus', onFocus);
    return () => {
      window.removeEventListener('focus', onFocus);
    };
  }, [enabled]);
  const devIds = multi ? devices.items.map((d) => d.id) : [null];
  const onlineDevIds = multi ? online.map((d) => d.id) : [null];
  const loadProjects = enabled && !alertsOnly;
  const [store, saveStore, reloadProj, projectReads] = useStoredProjects(loadProjects ? onlineDevIds : [], `${loadProjects}:${multi}:${onlineKey}`, projectActor);
  const [folders, reloadFolders, reloadOneFolder] = useFolders(loadProjects ? onlineDevIds : [], `${loadProjects}:${multi}:${onlineKey}`);
  // 某台电脑的 WebRTC 从连接中/重连中/连不上恢复成在线时，只重新拉取那台电脑的数据（不影响其他健康电脑）
  const links = useLinks();
  const prevLinks = useRef({});
  useEffect(() => {
    if (!rtcMode || !enabled) return;
    const prev = prevLinks.current;
    prevLinks.current = links;
    if (multi) {
      for (const id of onlineDevIds) {
        const host = deviceTransport(id).outer ?? id;
        const was = prev[host]?.s;
        const now = links[host]?.s;
        if (now === 'online' && was && was !== 'online') {
          loadOne(id);
          if (loadProjects) { reloadProj(id); reloadOneFolder(id); }
        }
      }
    } else {
      const id = devices.def;
      const was = id && prev[id]?.s;
      const now = id && links[id]?.s;
      if (now === 'online' && was && was !== 'online') {
        reloadSingle();
        if (loadProjects) { reloadProj(null); reloadOneFolder(null); }
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [links, enabled, multi]);
  // 归档或删除成功后屏蔽旧快照，列表同步后释放，其他设备恢复时能重新出现。
  const [deleting, setDeleting] = useState(() => new Set());
  const hide = (id, on) =>
    setDeleting((d) => {
      const n = new Set(d);
      if (on) n.add(id);
      else n.delete(id);
      return n;
    });
  useEffect(() => {
    if (!deleting.size || !data?.items) return;
    const ids = new Set(data.items.map(i => i.id));
    if ([...deleting].some(id => !ids.has(id))) setDeleting(prev => new Set([...prev].filter(id => ids.has(id))));
  }, [data, deleting]);
  const items = (data?.items ?? []).filter((i) => !deleting.has(i.id) && !i.archived_at);
  const groupOwners = multi ? grouped?.owners ?? null : null;
  useEffect(() => {
    setLiveOwners(multi ? groupOwners : null);
    return () => setLiveOwners(null);
  }, [multi, groupOwners]);
  const itemDevice = (id) => (multi ? groupOwners?.get(id) ?? terminalDevice(id) : null);
  const [cache, setCache] = useState(() => readJson(CACHE_KEY, {}));
  // 远程地址只在多台电脑时用得上（合并同一个仓库）
  const dirsByDev = {};
  if (multi && loadProjects) {
    for (const dev of onlineDevIds) dirsByDev[dev] = [];
    const seen = new Set();
    const want = (dev, dir) => {
      if (!dir || !(dev in dirsByDev) || seen.has(`${dev}\n${dir}`)) return;
      seen.add(`${dev}\n${dir}`);
      dirsByDev[dev].push(dir);
    };
    for (const dev of onlineDevIds) for (const p of store[dev] ?? []) want(dev, p.workdir);
    for (const i of items) if (!i.container && !sshHostOf(i)) want(itemDevice(i.id), i.workdir);
  }
  const remotes = useRemotes(dirsByDev, multi && loadProjects);
  const devIdsKey = devIds.join(',');
  const onlineDevIdsKey = onlineDevIds.join(',');
  const projects = useMemo(
    () => mergeProjects({ devIds, store, items, multi, cache, onlineIds: new Set(onlineDevIds), folders, remotes, isLocalPin, localPins, defId: devices.def, itemDevice: (id) => (multi ? groupOwners?.get(id) ?? terminalDevice(id) : null) }),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- devIds/onlineDevIds 按内容键比较，避免每次渲染重复合并并读 localStorage
    [devIdsKey, store, items, multi, cache, onlineDevIdsKey, folders, remotes, localPins, devices.def, groupOwners],
  );
  // 记下每台在线电脑的项目，它离线后还能灰着显示
  const cacheSig = loadProjects && multi && data ? projects.filter((p) => !p.offline).map((p) => `${p.key}:${p.items.length}:${p.total}:${p.convAt}:${p.pinned}:${p.remote ?? ''}`).join('|') : '';
  useEffect(() => {
    if (!cacheSig) return;
    const next = { ...cache };
    for (const id of onlineDevIds) {
      if (!data.groups?.[id] || data.groups[id].error) continue;
      next[id] = projects
        .filter((p) => p.device === id)
        .slice(0, 30)
        .map((p) => ({ workdir: p.workdir, ...(p.ssh ? { name: p.ssh.name } : {}), count: p.items.length, used: p.used, pinned: p.pinned, total: p.total, remote: p.remote, convs: p.convs.map((c) => ({ agent: c.agent, id: c.id, title: c.title, updated_at: c.updated_at })) }));
    }
    setCache(next);
    writeJson(CACHE_KEY, next);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cacheSig]);

  // 在某个项目里新建了会话：记成最近用过，顺便记下这次的类型和选项
  const touchProject = (device, workdir, patch = {}) => {
    const used_at = new Date().toISOString();
    return saveStore(device, cur => {
      const old = cur.find(p => p.workdir === workdir);
      return [{ ...old, ...patch, workdir, used_at }, ...cur.filter(p => p.workdir !== workdir)];
    });
  };
  const removeProject = (device, workdir) => {
    if (isLocalPin(device)) {
      setLocalPins((cur) => {
        const next = setLocalPin(cur, device, workdir, false, devices.def);
        writeLocalPins(next);
        return next;
      });
    }
    return saveStore(device, cur => cur.filter((p) => p.workdir !== workdir));
  };
  /** 添加项目（`list`：[{ workdir, used_at }]，used_at 不给时是现在），已经有的只更新时间。 */
  const addProjects = async (device, list) => {
    // Resolve paths under the same account and device as the queued write.
    // Read /projects after mkdir so changes from the other window survive.
    const ready = [];
    await saveStore(device, cur => {
      const now = new Date().toISOString();
      const keys = new Set(ready.map(x => dirKey(x.workdir)));
      const added = ready.map(x => ({ ...cur.find(p => dirKey(p.workdir) === dirKey(x.workdir)), workdir: x.workdir, used_at: x.used_at || now }));
      return [...added, ...cur.filter(p => !keys.has(dirKey(p.workdir)))];
    }, {
      report: true,
      prepare: async (client, check) => {
        const seen = new Set();
        for (const item of list) {
          const workdir = await ensureProjectFolder(client, item.workdir, check);
          const key = dirKey(workdir);
          if (!seen.has(key)) ready.push({ ...item, workdir });
          seen.add(key);
        }
      },
    });
    reloadFolders();
    return ready;
  };
  /** 置顶 / 取消置顶（未登录看看账号或共享电脑只在本地 App / 浏览器生效；已登录的本人电脑写入 /projects 同步）。 */
  const pinProject = (device, workdir, pinned) => {
    if (isLocalPin(device)) {
      setLocalPins((cur) => {
        const next = setLocalPin(cur, device, workdir, pinned, devices.def);
        writeLocalPins(next);
        return next;
      });
      return Promise.resolve();
    }
    return saveStore(device, cur => cur.some(p => p.workdir === workdir)
      ? cur.map(p => p.workdir === workdir ? { ...p, pinned } : p)
      : [...cur, { workdir, pinned, used_at: '' }]);
  };

  // 最近打开的会话（在后台保持连接，切回去不用重新连）
  const [recent, setRecent] = useState(() => {
    const v = readJson(RECENT_KEY, []);
    return Array.isArray(v) ? v.filter((x) => typeof x === 'string').slice(0, RECENT_MAX) : [];
  });
  useEffect(() => writeJson(RECENT_KEY, recent), [recent]);
  const openRecent = (id) => setRecent((r) => [id, ...r.filter((x) => x !== id)].slice(0, RECENT_MAX));
  const closeRecent = (id) => setRecent((r) => r.filter((x) => x !== id));

  // 顶部标签：按打开的先后排，新开的插在当前标签右边（不会自己换位置）；关掉只是收起，终端照常运行。
  // 固定的标签排在最前；预览标签（tabPrefs.preview）会被下一次预览打开替换；关掉的记进“最近收起”（刷新也在）。
  const [tabPrefs] = useTabPrefs();
  const [tabs, setTabsState] = useState(() => {
    const v = readJson(TABS_KEY, null) ?? readJson(RECENT_KEY, []);
    return Array.isArray(v) ? v.filter((x) => typeof x === 'string').slice(0, TABS_MAX) : [];
  });
  const tabsRef = useRef(tabs);
  const undoBatchRef = useRef(null);
  // 同一轮里连着调用（openSession 之后 SessionStage 又 openTab）要看到前一次的结果，所以经 ref 改
  const setTabs = (fn) => {
    const next = typeof fn === 'function' ? fn(tabsRef.current) : fn;
    if (next === tabsRef.current) return;
    tabsRef.current = next;
    setTabsState(next);
  };
  useEffect(() => writeJson(TABS_KEY, tabs), [tabs]);
  const [pinnedTabs, setPinnedState] = useState(() => {
    const v = readJson(TAB_PINNED_KEY, []);
    return Array.isArray(v) ? v.filter((x) => typeof x === 'string') : [];
  });
  const pinnedRef = useRef(pinnedTabs);
  const setPinned = (next) => {
    pinnedRef.current = next;
    setPinnedState(next);
  };
  useEffect(() => writeJson(TAB_PINNED_KEY, pinnedTabs), [pinnedTabs]);
  // 预览标签 { id, at }（at = 变成预览的时间：之后在里面输入过就转正）
  const [previewTab, setPreviewState] = useState(() => {
    const v = readJson(TAB_PREVIEW_KEY, null);
    return v && typeof v.id === 'string' ? v : null;
  });
  const previewRef = useRef(previewTab);
  const setPreview = (v) => {
    previewRef.current = v;
    setPreviewState(v);
  };
  useEffect(() => writeJson(TAB_PREVIEW_KEY, previewTab), [previewTab]);
  // 最近收起的标签 [{ id, at, auto }]，新的在后
  const [closedTabs, setClosed] = useState(() => {
    const v = readJson(TAB_CLOSED_KEY, []);
    return Array.isArray(v) ? v.filter((x) => x && typeof x.id === 'string').slice(-TAB_CLOSED_MAX) : [];
  });
  useEffect(() => writeJson(TAB_CLOSED_KEY, closedTabs), [closedTabs]);
  // 每个标签最后一次被看（切到它）的时间：自动收起、超出上限时先收最久没看的
  const tabSeen = useRef(readJson(TAB_SEEN_KEY, {}));
  const markTabSeen = (id) => {
    const keep = new Set(tabsRef.current);
    const next = { [id]: Date.now() };
    for (const [k, v] of Object.entries(tabSeen.current)) if (k !== id && keep.has(k)) next[k] = v;
    tabSeen.current = next;
    writeJson(TAB_SEEN_KEY, next);
  };
  const pinsFirst = (list, pins = pinnedRef.current) => [...list.filter((x) => pins.includes(x)), ...list.filter((x) => !pins.includes(x))];
  const recordClosed = (ids, auto) => {
    if (!ids.length) return;
    const now = Date.now();
    setClosed((c) => [...c.filter((x) => !ids.includes(x.id)), ...ids.map((id) => ({ id, at: now, auto: Boolean(auto) }))].slice(-TAB_CLOSED_MAX));
  };
  /**
   * 打开一个标签。preview：预览打开（在会话栏里单击）——有预览标签就就地替换它；after：插在这个标签右边（当前标签）。
   * 已经开着的不动（也不会转正）。超过上限时把最久没看的（不含固定的）收进“最近收起”。
   */
  const openTab = (id, { preview = false, after = null } = {}) => {
    const cur = tabsRef.current;
    if (cur.includes(id)) return;
    undoBatchRef.current?.pending.delete(id);
    const pins = pinnedRef.current;
    const pv = previewRef.current?.id;
    const asPreview = preview && tabPrefs.preview;
    let next = [...cur];
    if (asPreview && pv && next.includes(pv) && !pins.includes(pv)) next[next.indexOf(pv)] = id;
    else {
      const at = after ? next.indexOf(after) : -1;
      if (at >= 0) next.splice(Math.max(at + 1, next.filter((x) => pins.includes(x)).length), 0, id);
      else next.push(id);
    }
    if (asPreview) setPreview({ id, at: Date.now() });
    else if (pv && !next.includes(pv)) setPreview(null);
    if (next.length > TABS_MAX) {
      const seen = tabSeen.current;
      const drop = next
        .filter((x) => x !== id && x !== after && !pins.includes(x))
        .sort((a, b) => (seen[a] ?? 0) - (seen[b] ?? 0))
        .slice(0, next.length - TABS_MAX);
      next = next.filter((x) => !drop.includes(x));
      recordClosed(drop, true);
    }
    setClosed((c) => (c.some((x) => x.id === id) ? c.filter((x) => x.id !== id) : c));
    setTabs(pinsFirst(next));
  };
  const legacyTabRows = useRef(new WeakMap());
  // Legacy rows without a creation marker are only comparable for the lifetime
  // of the exact object. Never recover a same-ID replacement by guessing.
  const tabBirth = row => {
    const born = row.created_at || row.started_at;
    if (born) return born;
    if (!legacyTabRows.current.has(row)) legacyTabRows.current.set(row, Symbol('tab instance'));
    return legacyTabRows.current.get(row);
  };
  /** 收起标签。record：记进“最近收起”（会话被删掉时不记）；auto：是自动收起的。 */
  const closeTabs = (ids, { record = true, auto = false, reversible = false } = {}) => {
    const gone = new Set(ids);
    const before = tabsRef.current;
    const hidden = before.filter(id => gone.has(id));
    for (const id of gone) undoBatchRef.current?.pending.delete(id);
    const receipt = reversible && record && !auto && hidden.length ? { order: [...before], pending: new Set(hidden) } : null;
    if (receipt) {
      // Keep only a locator and a creation marker, never a cached title or row.
      receipt.targets = new Map();
      for (const id of hidden) {
        const row = itemById.get(id);
        if (readable && row && can(me, 'read_session', row))
          receipt.targets.set(id, { device: multi ? ownerOf(id) : selfId ?? devices.def ?? 'self', birth: tabBirth(row) });
      }
      undoBatchRef.current = receipt;
    }
    if (record) recordClosed(hidden, auto);
    else {
      setClosed(c => c.filter(x => !gone.has(x.id)));
      for (const id of gone) lastSeen.current.delete(id);
      forgetInstances(gone, ids.map(terminalDevice));
    }
    setTabs((t) => t.filter((x) => !gone.has(x)));
    setRecent((r) => r.filter((x) => !gone.has(x)));
    if (previewRef.current && gone.has(previewRef.current.id)) setPreview(null);
    if (pinnedRef.current.some((x) => gone.has(x))) setPinned(pinnedRef.current.filter((x) => !gone.has(x)));
    return receipt;
  };
  const tabCheck = (id, receipt) => {
    const row = itemById.get(id), target = receipt?.targets.get(id);
    const device = multi ? ownerOf(id) : selfId ?? devices.def ?? 'self';
    const dev = multi ? target?.device ?? device : null;
    const src = multi ? grouped?.groups?.[dev] : single;
    const online = multi ? Boolean(dev && devices.byId(dev)?.online && devConnOk(dev)) : devConnOk(selfId ?? devices.def);
    const error = (multi ? src?.error : singleError) || null;
    // Offline providers remove their rows entirely. A previously authorized
    // locator can wait for reconnection, but can never authorize a restoration.
    const permitted = readable && (!receipt || Boolean(target) && undoBatchRef.current === receipt) &&
      (!row ? Boolean(target) : can(me, 'read_session', row) &&
        (!target || (target.device === device && target.birth === tabBirth(row))));
    return { state: tabCatalogState(permitted, online, src, error, sourceToken(dev), row), error, dev };
  };
  const tabReady = id => tabCheck(id).state === 'ready';
  // A same-version SSE handshake can omit the first snapshot. Only probe the
  // associated device and only for explicit user intent, never the whole team.
  const confirmTabSources = (ids, receipt) => {
    const requested = new Set();
    for (const id of ids) {
      const { state, dev } = tabCheck(id, receipt);
      if (state !== 'check' || requested.has(dev)) continue;
      requested.add(dev);
      if (multi) loadOne(dev); else reloadSingle();
    }
  };
  const restoreTabBatch = (receipt, mayRead) => {
    if (!receipt || undoBatchRef.current !== receipt) return null;
    const live = [], retry = [];
    for (const id of receipt.pending) {
      const { state } = tabCheck(id, receipt);
      if (state === 'ready') { if (mayRead(id)) live.push(id); }
      else if (state !== 'exclude') retry.push(id);
    }
    const { next, restored } = restoreBatchOrder(receipt.order, tabsRef.current, live, TABS_MAX);
    receipt.pending = new Set(retry);
    if (!retry.length) undoBatchRef.current = null;
    if (restored.length) {
      setTabs(pinsFirst(next));
      setClosed(c => c.filter(x => !restored.includes(x.id)));
    }
    return { restored, remaining: retry.length };
  };
  const moveTab = (id, to) =>
    setTabs((t) => {
      const rest = t.filter((x) => x !== id);
      rest.splice(Math.max(0, Math.min(to, rest.length)), 0, id);
      return pinsFirst(rest);
    });
  /** 预览标签转正（在里面输入过、双击、拖动）。 */
  const keepTab = (id) => {
    if (previewRef.current?.id === id) setPreview(null);
  };
  const pinTab = (id, on) => {
    const pins = on ? [...pinnedRef.current.filter((x) => x !== id), id] : pinnedRef.current.filter((x) => x !== id);
    setPinned(pins);
    if (on) keepTab(id);
    setTabs((t) => pinsFirst(t.includes(id) ? t : [...t, id], pins));
  };
  /** 取出最近收起的一个（还没重新打开的），返回 id；没有返回 null。 */
  const takeClosed = (id = null) => {
    const open = new Set(tabsRef.current);
    const list = closedTabs.filter((x) => !open.has(x.id));
    const hit = id ? list.find((x) => x.id === id) : list[list.length - 1];
    if (!hit) return null;
    setClosed((c) => c.filter((x) => x.id !== hit.id));
    return hit.id;
  };
  const [tabDev, setTabDev] = useState(() => {
    const v = readJson(TABDEV_KEY, {});
    return v && typeof v === 'object' && !Array.isArray(v) ? v : {};
  });
  // 单台时那台电脑的 id（网页里只有一台、或者“只看这台电脑”）；本机 App 只看本机时不知道，记成 'self'
  const selfId = devices.pinned ?? (devices.items.length === 1 ? devices.items[0].id : null);
  // 记下各个标签（和后台保持连接的会话）在哪台电脑上；只留还开着的。单台时只记在当前列表里看到的（免得把未加载或断连时的其他电脑标签误标成 self）
  const owned = [...new Set([...tabs, ...recent])];
  const itemById = new Map(items.map((i) => [i.id, i]));
  const itemIds = new Set(itemById.keys());
  const ownerOf = (id) => (multi ? itemDevice(id) : null) ?? tabDev[id] ?? (!multi && itemIds.has(id) ? selfId ?? 'self' : null);
  const ownerSig = owned.map((id) => `${id}=${ownerOf(id) ?? ''}`).join(',');
  useEffect(() => {
    const next = {};
    for (const id of owned) {
      const dev = ownerOf(id);
      if (dev) next[id] = dev;
    }
    if (JSON.stringify(next) === JSON.stringify(tabDev)) return;
    setTabDev(next);
    writeJson(TABDEV_KEY, next);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ownerSig]);
  /**
   * 检查某会话在当前这次**在线且新鲜**的列表里是否缺失；返回本次轮询序号 key，不能确认时返回 null。
   * 不知道在哪台电脑上、那台电脑离线/断连/出错、列表还没到或仍是快照，都不算缺失。
   */
  const loadedDev = (dev) => {
    const group = grouped?.groups?.[dev];
    return Boolean(group && group.sourceScope === sourceToken(dev) && !group.error && !group.stale &&
      devices.byId(dev)?.online && devConnOk(dev));
  };
  const missPollKey = (id) => {
    if (itemIds.has(id)) return null;
    if (!multi) {
      if (!single || single.stale || singleError || !devConnOk(selfId ?? devices.def)) return null;
      const dev = tabDev[id];
      if (!dev) return devices.items.length <= 1 && !devices.localOnly ? `s:${single.seq ?? 0}` : null;
      return dev === 'self' || dev === selfId ? `s:${single.seq ?? 0}` : null;
    }
    const dev = itemDevice(id) ?? (tabDev[id] !== 'self' ? tabDev[id] : null);
    if (dev) return loadedDev(dev) ? `d:${dev}:${grouped.groups[dev].seq ?? 0}` : null;
    if (devices.items.length > 0 && devices.items.every((d) => d.online && loadedDev(d.id))) {
      return `all:${devices.items.map((d) => `${d.id}=${grouped.groups[d.id]?.seq ?? 0}`).join(',')}`;
    }
    return null;
  };
  // 连续两次新鲜轮询都看不到才算真的被删掉（主动删除 deleting 立即生效），避免断连/重启瞬间的异常列表把已打开的标签误清
  const missRef = useRef(new Map());
  useEffect(() => {
    const ownedSet = new Set(owned);
    for (const k of missRef.current.keys()) {
      if (!ownedSet.has(k)) missRef.current.delete(k);
    }
    for (const id of owned) {
      const key = missPollKey(id);
      if (!key) {
        missRef.current.delete(id);
      } else {
        const prev = missRef.current.get(id);
        if (!prev) missRef.current.set(id, { firstKey: key, confirmed: false });
        else if (prev.firstKey !== key) prev.confirmed = true;
      }
    }
  });
  const gone = (id) => {
    if (deleting.has(id)) return true;
    if (itemIds.has(id)) return false;
    const key = missPollKey(id);
    if (!key) return false;
    return missRef.current.get(id)?.confirmed === true;
  };
  /**
   * 会话所在的电脑连不上：多台时那台电脑离线、断连或取列表出了网络错误；单台时断连或取列表出了网络错误。
   * 打开着的标签不关、终端不卸载，内容照样能看（只是不能输入），电脑回来后终端自己重连。
   */
  const transient = (e) => Boolean(e) && (!e.status || e.status >= 500);
  const offline = (id) => {
    if (!multi) return transient(singleError) || !devConnOk(selfId ?? devices.def);
    const dev = itemDevice(id) ?? (tabDev[id] !== 'self' ? tabDev[id] : null);
    if (!dev) return false;
    return devices.byId(dev)?.online === false || transient(grouped?.groups?.[dev]?.error) || !devConnOk(dev);
  };
  // 离线电脑上的会话从列表里没了：记下最后一次看到的样子，打开着的标签照样显示（上限 256 条防长期运行内存增长）
  const lastSeen = useRef(new Map());
  for (const i of items) lastSeen.current.set(i.id, i);
  if (lastSeen.current.size > 256) {
    const keep = new Set([...itemIds, ...tabs, ...recent]);
    for (const k of lastSeen.current.keys()) {
      if (lastSeen.current.size <= 256) break;
      if (!keep.has(k)) lastSeen.current.delete(k);
    }
  }
  const projectGroups = useMemo(() => groupProjects(projects, multi), [projects, multi]);
  // 电脑上点会话 / 标签后要把焦点交给它的输入框（终端或对话输入框）；同一个会话再点也要，所以带个计数
  const [focusReq, setFocusReq] = useState({ id: null, n: 0 });
  const requestFocus = useCallback((id) => setFocusReq((f) => ({ id, n: f.n + 1 })), []);

  const focusAccess = focusCatalogAccess({ itemById, readable, me, multi, ownerOf, grouped, single, singleError, loadedDev,
    devConnOk, selfId, devices, offline, scopeRef, focusScope, sourceToken, loadOne, reloadSingle });
  const value = {
    multi,
    items,
    groups: data?.groups ?? null,
    loading: enabled && !data && !(multi ? false : singleError),
    error: multi ? null : singleError,
    reload,
    rememberItem,
    reloadFolders,
    /** 归档或删除成功后屏蔽旧快照，恢复时解除屏蔽。 */
    hide,
    projects,
    /** 项目合成的组（多台电脑上的同一个仓库一组，见 groupProjects） */
    projectGroups,
    touchProject,
    removeProject,
    addProjects,
    pinProject,
    /** 那台电脑上记着的项目已经取到了（还没取到时项目列表里可能还缺它的项目） */
    storeLoaded: (device) => Object.hasOwn(projectReads, device ?? ''),
    storeError: (device) => projectReads[device ?? ''],
    retryStore: reloadProj,
    recent,
    openRecent,
    closeRecent,
    tabs,
    openTab,
    closeTabs,
    moveTab,
    keepTab,
    pinTab,
    pinnedTabs,
    previewTab: previewTab && tabs.includes(previewTab.id) ? previewTab : null,
    closedTabs: closedTabs.filter((x) => !tabs.includes(x.id)).reverse(),
    takeClosed,
    restoreTabBatch,
    tabReady,
    confirmTabSources,
    tabCheck,
    markTabSeen,
    tabSeenAt: (id) => tabSeen.current[id] ?? 0,
    focusReq,
    requestFocus,
    byId: (id) => items.find((i) => i.id === id) ?? null,
    /** 同 byId；电脑离线或刚断连重连时给最后一次看到的（含快照，只用来显示） */
    known: (id) => items.find((i) => i.id === id) ?? (gone(id) ? null : lastSeen.current.get(id) ?? knownInstance(id) ?? null),
    ownerOf,
    offline,
    // A cached or partially disconnected catalog may still show the old row in its project.
    // Action-oriented views may present state only from its authorized, current live source.
    focusScope, sourceToken,
    sourceOnline: (dev) => readable && (!multi || Boolean(devices.byId(dev)?.online)) && devConnOk(dev ?? selfId ?? devices.def),
    checkingSource: (id, dev = multi ? ownerOf(id) : null) => {
      if (!readable || !checking(dev ?? selfId ?? devices.def)) return false;
      if (multi && (!dev || dev !== ownerOf(id))) return false;
      const row = itemById.get(id);
      const source = multi ? grouped?.groups?.[dev] : single;
      return !!row && can(me, 'read_session', row) && !source?.stale && !(multi ? source?.error : singleError)
        && source?.sourceScope === sourceToken(dev) && source?.focusRows?.has(row);
    },
    ...focusAccess,
    gone,
    projectOf: (i) => projects.find((p) => p.items.includes(i)) ?? null,
  };
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}
