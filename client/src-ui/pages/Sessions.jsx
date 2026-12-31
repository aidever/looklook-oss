import AttnPeek from '../shared/AttnPeek.jsx';
import { boardSummary, clockAt } from '../shared/board.js';
import { buildAttentionRows, focusState, focusTime, hasFocusAlert, matchesSessionStatus, priorResults, rowState, sessionProgress } from '../shared/sessionFilters.js';
// 会话（首页）：左侧栏里的项目和会话列表、右边打开的会话。新会话是草稿页（Draft.jsx）：点“新会话”、项目上的 +
// 马上出现在当前项目里，写下第一句、回车才启动；草稿在侧栏这个项目最上面、标签栏最后各有一行。
// 项目下面是这个文件夹里的全部会话：在运行的，加上 Claude Code、Codex 存着的以前的对话（点一下接着聊），
// 侧栏每个项目只列最近几个，其余在项目页（Project.jsx）。
// 项目 = 某台电脑上的一个文件夹（见 shared/sessions.jsx）。电脑用颜色 + 系统图标区分（shared/brands.jsx）。
// 电脑上会话在右边打开，最近打开的几个在后台保持连接；手机上整页打开 /t/{id}（有按键条）。
import { Archive, AlertCircle, Check, ChevronDown, ChevronLeft, ChevronRight, Link2, RotateCcw, Sparkles, Square, TextCursorInput, ChevronsDownUp, ChevronsUpDown, Container, Copy, Ellipsis, Eraser, EyeOff, Folder, FolderPlus, History, Infinity as InfinityIcon, Laptop, Lightbulb, ListTree, Lock, Moon, PanelLeftClose, Pin, PinOff, Play, Plus, Search, Server, SlidersHorizontal, Trash2, Users, X } from 'lucide-react';
import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useAssistantSummary, useStatus } from '../App.jsx';
import { api, deviceApi, rememberTerminals, rtcMode, terminalDevice } from '../shared/api.js';
import { setFocusedDevice } from '../shared/conn.js';
import { CHAT_LAUNCHES } from '../shared/chat.js';
import { defaultFullAccess } from '../shared/permDefaults.js';
import { DeviceAvatar, deviceColor, DeviceTag, LaunchIcon, SessionIcon } from '../shared/brands.jsx';
import { deviceName, LocalOnlyToggle, osLabel, RenameDeviceDialog, useDevices } from '../shared/devices.jsx';
import { errorText } from '../shared/i18n.js';
import { linkFailure, linkLabel, linkState, useLinks } from '../shared/paths.jsx';
import { isTouch } from '../shared/KeyBar.jsx';
import PopMenu from '../shared/PopMenu.jsx';
import { Link, useRouter } from '../shared/router.jsx';
import ArchivedSessions from '../shared/ArchivedSessions.jsx';
import { useSessionArchive } from '../shared/useSessionArchive.js';
import { IdleCleanupDialog } from '../shared/IdleCleanup.jsx';
import { conversationAt, isUnboundHistory, needsInstanceRefresh, sidebarEntries } from '../shared/projectEntries.js';
import { baseName, customName, inputAt, isActive as isLive, isDraftProject, isSshProject, projectEntries, projectPath, RECENT_CONVS, sessionDir, sessionState, sessionTitle, sshHostOf, startedAt, useSessions } from '../shared/sessions.jsx';
import { IS_MAC, isMod, keyLabel } from '../shared/hotkeys.js';
import { useTabPrefs } from '../shared/tabPrefs.js';
import { menuDismissKey, menuKeyIndex, menuPlacement, siblingTabs, tabMenuTargets } from '../shared/tabMenu.js';
import { resolveTabDevice } from '../shared/tabDevice.js';
import { knownInstanceDevice } from '../shared/snapshot.js';
import './SessionTabMenu.css';
import KeyHint from '../shared/KeyHint.jsx';
import { openSshHost, sshAddr, useSshHosts } from '../shared/sshHosts.js';
import { Button, ErrorNote, Modal, Spinner, useConfirm, useToast } from '../shared/ui.jsx';
import { usePressActivate } from '../shared/press.js';
import { can, memberName, sessionOwner, useMe, useMeState } from '../shared/me.jsx';
import { Avatar } from './Members.jsx';
import { AddProjectDialog } from './AddProject.jsx';
import { HomeScreenTip, Onboarding } from './Onboarding.jsx';
import { TipBar, useTip } from '../shared/tips.jsx';
import { CAN_FORK } from './History.jsx';
import { BackendNote, InstanceDialog, LogsDialog, useInstanceActions } from './Terminals.jsx';
import { TermPane } from './TerminalView.jsx';
import { canOpenContextMenu, useContextMenu } from '../shared/ContextMenu.jsx';
import { isDesktopApp, touchUi, useLayer } from '../shared/layers.js';
import { canFoldSession, foldListRest, resumeBoundSession, stopThenCloseListTab, focusSessions, focusWarmSources, orderMatches, rankListEntry, recordSessionVisit, sessionQuery, sessionRank, visibleFilterReset, visitedSession } from '../shared/sessionListDiscovery.js';
import './SessionDiscovery.css';

// 项目“⋯”里换个类型新建
export const QUICK_LAUNCHES = ['claude', 'codex', 'agy', 'shell'];
export const AI_TOOLS = ['codex', 'claude', 'agy'];
export const FULL_ACCESS = ['codex', 'claude', 'agy'];

/**
 * 新会话默认带不带全部权限：统一跟随那台电脑设置里的“新 AI 会话的权限”（`default_full_access`），
 * 不再跟着项目里最近一个会话跑偏。
 */
export function fullAccessFor(_p, settings) {
  return defaultFullAccess(settings);
}
const FOLD_KEY = 'looklook.fold';
const GROUP_KEY = 'looklook.groupby';
const DEVF_KEY = 'looklook.devfilter';
const QUERY_KEY = 'looklook.query';
const VISITED_KEY = 'looklook.lastVisitedSession';
const VISITS_KEY = 'looklook.sessionVisits';
const ONLINE_KEY = 'looklook.devonline';
const STATUS_KEY = 'looklook.sstatus';
// 按谁开的看（多人时，docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §10）：'' 全部、ME 只看我的、其他是某个成员的 id
const BY_KEY = 'looklook.sby';
const ME = '\u0001me';
// 会话栏顶上的标签：会话 / SSH（连 SSH 主机的会话按主机分在 SSH 下），记在浏览器里
const TAB_KEY = 'looklook.sidetab';
const SIDE_TABS = ['sessions', 'ssh'];
// 按项目看时默认列最近输入的几个会话，运行中、等你处理和正开着的始终列出。
const SIDE_SHOW = 10;
// 项目多于这么多时，一个月没用过的收进一组
const OLD_MIN = 8;
const MONTH = 30 * 86400e3;

function readStore(storage, key, fallback) {
  try {
    return JSON.parse(storage.getItem(key) ?? 'null') ?? fallback;
  } catch {
    return fallback;
  }
}
function writeStore(storage, key, value) {
  try {
    storage.setItem(key, JSON.stringify(value));
  } catch {
    /* 无痕模式等：只是不记住 */
  }
}

/** 会话在本页打开（电脑）还是整页打开（手机、平板，有按键条）。 */
export const opensInPage = () => !isTouch();

// ---------------- 会话页的公共操作：打开、新建、编辑、运行记录 ----------------

const UiCtx = createContext(null);

export function useSessionUi() {
  return useContext(UiCtx);
}

export function SessionUiProvider({ children }) {
  const { t } = useTranslation();
  const s = useSessions();
  const devices = useDevices();
  const { navigate, path } = useRouter();
  const { status } = useStatus();
  const { me, verified } = useMeState();
  const readAllowed = (i) => !!(i && verified && !me.login_required && status.account.allowed && can(me, 'read_session', i));
  const visitKey = (i) => {
    const born = i?.created_at || i?.started_at;
    if (!born || !readAllowed(i)) return '';
    return JSON.stringify([me.member.id, me.role ?? me.member.role, terminalDevice(i.id) ?? devices.pinned ?? devices.def ?? 'local', i.id, born]);
  };
  const visitedId = visitedSession(path);
  const visited = visitedId && s.isFresh(visitedId) && !s.offline(visitedId) && s.byId(visitedId);
  const marker = visited && !visited.archived_at ? visitKey(visited) : '';
  const [visitMarkers, setVisitMarkers] = useState(() => recordSessionVisit(readStore(sessionStorage, VISITS_KEY, []), null));
  useEffect(() => {
    if (!marker) return;
    setVisitMarkers(previous => previous[0] === marker ? previous : recordSessionVisit(previous, marker));
    writeStore(sessionStorage, VISITED_KEY, visitedId);
  }, [visitedId, marker]);
  useEffect(() => { writeStore(sessionStorage, VISITS_KEY, visitMarkers); }, [visitMarkers]);
  const toast = useToast();
  const confirm = useConfirm();
  const [dialog, setDialog] = useState(null);
  const [preview, setPreview] = useState(null);
  const previewResult = (i) => {
    const device = s.focusSource(i.id);
    if (device === undefined || !s.isFresh(i.id) || !readAllowed(i)) return;
    setPreview({ id: i.id, version: i.focus?.id, created: i.created_at, device, scope: s.sourceToken(device), filter: devices.scope });
  };
  const origin = preview && s.byId(preview.id);
  const result = origin && (origin.focus?.id === preview.version ? origin :
    priorResults(origin,true).find(r => r.focus.id === preview.version));
  const checking = result && s.checkingSource(result.id, preview.device);
  const canPreview = !!(result && !result.archived_at && (!result.running || result.focus?.index != null) && readAllowed(result) &&
    preview.scope === s.sourceToken(preview.device) && devices.scope === preview.filter &&
    (checking || (s.isFresh(result.id) && s.focusSource(result.id) === preview.device)) && result.created_at === preview.created &&
    result.focus?.id === preview.version);
  useEffect(() => {
    if (preview && !canPreview) setPreview(null);
  }, [preview, canPreview]);
  const [logs, setLogs] = useState(null);
  // 添加项目的弹窗（{ device }：先选中哪台电脑）
  const [adding, setAdding] = useState(null);
  // 草稿页要预先填好的（项目、类型）；nonce 让草稿页重新初始化
  const [start, setStart] = useState({ nonce: 0, quick: true });
  // 草稿页开着时它在哪个项目（{ device, workdir, container }）：侧栏、标签栏显示“新会话 · 草稿”
  const [draftAt, setDraftAt] = useState(null);
  const [draftTab, setDraftTab] = useState(null);
  /** 打开会话。preview：从会话栏单击打开，占预览标签（见 tabPrefs.js）；新标签插在当前标签右边。 */
  const openSession = (id, { preview = false } = {}) => {
    // 手机上整页打开
    if (!opensInPage()) return navigate(`/t/${id}`);
    s.openTab(id, { preview, after: path.match(/^\/s\/([^/]+)/)?.[1] ?? null });
    s.openRecent(id);
    s.requestFocus(id);
    if (path !== `/s/${id}`) navigate(`/s/${id}`);
  };
  /** 全局新开直接聊。项目内的 + 和恢复草稿仍用它们明确指定的目录。 */
  const newSession = (want = {}) => {
    const quick = !want.workdir && !want.container;
    setStart((x) => ({ quick, ...want, nonce: x.nonce + 1 }));
    navigate(opensInPage() && me.solo ? '/' : '/new');
  };

  const pendingStops = useRef(new Set());
  const currentList = useRef(null);
  const closeListTab = id => {
    if (!s.tabs?.includes(id)) return;
    const at = s.tabs.indexOf(id);
    const next = s.tabs[at + 1] ?? s.tabs[at - 1];
    s.closeTabs([id]);
    if (visitedSession(path) === id) {
      if (next) openSession(next);
      else navigate('/');
    }
  };
  const tabTarget = row => {
    if (!row?.id || !s.tabs?.includes(row.id) || !s.isFresh(row.id) || s.offline(row.id) || !readAllowed(row) || row.archived_at) return null;
    const dev = devices.multi ? terminalDevice(row.id) : devices.pinned ?? devices.def ?? null;
    if (devices.multi && !dev) return null;
    return { id: row.id, createdAt: row.created_at, device: dev, member: me.member.id, scope: s.sourceToken(dev), row };
  };
  useLayoutEffect(() => {
    currentList.current = { target: id => tabTarget(s.byId(id)), closeListTab,
      canResume: (dev, scope, row) => {
        if (!scope || !s.sourceOnline(dev) || s.sourceToken(dev) !== scope) return false;
        if (!row) return true;
        const live = s.byId(row.id);
        if (live && (live.created_at !== row.created_at || (s.multi && s.ownerOf(row.id) !== dev))) return false;
        return readAllowed(row) && readAllowed(live || row) &&
          (row.running || row.task_alive || (can(me, 'write_session', row) && can(me, 'write_session', live || row)));
      },
      canFocus: (target, restoring) => {
        const row = s.byId(target.id);
        return readAllowed(row) && can(me, 'write_session', row) && s.isFresh(target.id) &&
          s.focusSource(target.id) === target.dev && s.sourceToken(target.dev) === target.scope &&
          row.created_at === target.created && (row.focus?.id === target.version || row.focus?.previous?.some(r => r.id === target.version) || (restoring && !row.focus?.id));
      },
      canStop: row => readAllowed(row) && can(me, 'write_session', row) };
    return () => { currentList.current = null; };
  });
  const stopAndClose = async row => {
    const target = tabTarget(row);
    if (!target?.createdAt || !currentList.current?.canStop(row) || pendingStops.current.has(row.id)) return;
    pendingStops.current.add(row.id);
    try {
      const result = await stopThenCloseListTab(target, {
        current: () => currentList.current?.target(row.id),
        writable: i => !!currentList.current?.canStop(i),
        confirm: () => confirm({ title: t('sess.listActions.stopTitle', { name: sessionTitle(row) || row.name }),
          body: t('sess.listActions.stopBody'), confirm: t('sess.listActions.stopClose'), danger: true }),
        client: deviceApi(target.device), close: () => currentList.current?.closeListTab(row.id),
      });
      if (result === 'changed') toast(t('sess.listActions.changed'), 'error');
      if (result === 'unconfirmed') toast(t('sess.listActions.unconfirmed'), 'error');
      if (result === 'closed') toast(t('sess.listActions.stopped'), 'ok');
    } catch (error) { toast(errorText(t, error), 'error'); }
    finally { pendingStops.current.delete(row.id); }
  };
  const listTabMenu = row => {
    if (!s.tabs?.includes(row.id)) return [];
    const active = row.running === true || row.task_alive === true;
    return [
      { icon: X, label: t('sess.listActions.close'), onClick: () => currentList.current?.closeListTab(row.id) },
      active && tabTarget(row)?.createdAt && can(me, 'write_session', row) &&
        { icon: Square, danger: true, label: t('sess.listActions.stopClose'), onClick: () => stopAndClose(row) },
    ].filter(Boolean);
  };
  /** 在某个项目里开草稿。 */
  const draftIn = (p, skill) => newSession({
    device: p.device,
    workdir: p.container || p.quick ? '' : p.workdir,
    container: p.container,
    skill,
  });
  /** 那台电脑的设置：顶栏选中的那台用已有的状态，别的电脑现取。 */
  const settingsOf = async (device) =>
    devices.multi && device && device !== devices.selected ? ((await deviceApi(device).get('/status').catch(() => null))?.settings ?? null) : status.settings;
  /** 在项目里直接新建一个（类型默认用这个项目上次用的，全部权限见 [`fullAccessFor`]），启动并打开；提示条里可以撤销。 */
  const quickCreate = async (p, launch = p.launch || 'claude') => {
    const client = deviceApi(p.device);
    try {
      const tools = AI_TOOLS.includes(launch) && !p.container ? await client.get('/tools').catch(() => null) : null;
      if (tools && !tools.tools?.[launch]) {
        newSession({ device: p.device, workdir: p.workdir, launch });
        return;
      }
      const full = !p.quick && FULL_ACCESS.includes(launch) && fullAccessFor(p, await settingsOf(p.device));
      const r = await client.post('/instances', {
        name: '',
        workdir: p.container ? '' : p.workdir,
        quick_chat: p.quick || undefined,
        container: p.container ? { name: p.container.name, dir: p.container.dir } : undefined,
        launch,
        command: '',
        shell: p.shell ?? '',
        auto_start: Boolean(p.auto_start),
        full_access: full,
        start: true,
      });
      if (r.id) {
        rememberTerminals(p.device, [r]);
        s.rememberItem?.(r, p.device);
      }
      if (!p.container && !p.quick) s.touchProject(p.device, p.workdir, { launch });
      s.reload();
      s.reloadFolders();
      openSession(r.id);
      toast(t('sess.quick_done', { name: r.name }), 'ok', {
        label: t('sess.undo'),
        onClick: async () => {
          await client.del(`/instances/${r.id}`).catch(() => {});
          s.closeRecent(r.id);
          s.reload();
          if (window.location.pathname === `/s/${r.id}`) navigate('/');
        },
      });
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };
  /**
   * 接着以前的对话（History.jsx）：已经开在某个看看会话里的直接打开；否则新建一个会话接着它，
   * 名字用对话标题，全部权限等选项用这个项目上次的。`fork` 为复制一份接着，原来的不动。
   */
  const continueConv = async (device, c, fork = false) => {
    // 停着的会话也算（电脑端给停着的对话会话也标 instance_id）：启动它接着聊，不再开第二个
    if (c.instance_id && !fork) {
      const inst = !device || terminalDevice(c.instance_id) === device ? s.byId(c.instance_id) : null;
      if (!inst && c.archived_at) {
        if (!await confirm({ title: t('archive.notice'), body: c.title, confirm: t('archived.restore') })) return;
        await changeSessions([{ id: c.instance_id, device, archived_at: c.archived_at }], 'restore');
        return;
      }
      const dev = device ?? terminalDevice(c.instance_id) ?? devices.selected;
      const scope = s.sourceToken(dev);
      const current = row => currentList.current?.canResume(dev, scope, row);
      const result = await resumeBoundSession(c, {
        inst, fresh: s.isFresh(c.instance_id), client: deviceApi(dev),
        current,
      });
      if (!current()) return;
      if (!result) return toast(t('sess.listActions.changed'), 'error');
      // 列表仍在路上时，桌面标签也能立即找到刚核对过的运行中会话。
      if (result.row !== inst && !result.started) s.rememberItem(result.row, device);
      else rememberTerminals(device, [result.row]);
      if (result.started) s.reload();
      openSession(result.row.id);
      return;
    }
    const p = s.projects.find((x) => x.device === device && (x.workdir === c.workdir || x.workdirs?.includes(c.workdir)));
    // 这台电脑上已经没有这个工具了（卸载了、换了电脑）：去草稿页，那里会引导安装
    const tools = AI_TOOLS.includes(c.agent) ? await deviceApi(device).get('/tools').catch(() => null) : null;
    if (tools && !tools.tools?.[c.agent]) {
      newSession({ device, workdir: c.workdir, launch: c.agent });
      return;
    }
    const r = await deviceApi(device).post('/instances', {
      name: c.title.replace(/…$/, '').slice(0, 40),
      workdir: c.workdir,
      launch: c.agent,
      command: '',
      shell: p?.shell ?? '',
      auto_start: Boolean(p?.auto_start),
      full_access: FULL_ACCESS.includes(c.agent) && fullAccessFor(p, await settingsOf(device)),
      resume: { id: c.id, fork },
      start: true,
    });
    if (r.id) {
      rememberTerminals(device, [r]);
      s.rememberItem?.(r, device);
    }
    if (p) s.touchProject(device, p.workdir, { launch: c.agent });
    s.reload();
    s.reloadFolders();
    openSession(r.id);
    toast(t(fork ? 'hist.forked' : 'hist.continued', { name: r.name }), 'ok');
  };
  const changeSessions = useSessionArchive();
  const value = {
    visitMarkers, visitKey, readAllowed, listTabMenu, previewResult,
    canFocus: (item, restoring) => currentList.current?.canFocus(item, restoring),
    changeSessions,
    openSession,
    newSession,
    draftIn,
    draftAt,
    setDraftAt,
    draftTab, setDraftTab,
    continueConv,
    quickCreate,
    start,
    edit: (inst) => setDialog({ initial: inst }),
    install: (preset, device, workdir) => setDialog({ preset, device, workdir }),
    logs: setLogs,
    addProject: (want = {}) => setAdding(want),
    openProject: (p) => navigate(projectPath(p)),
  };
  return (
    <UiCtx.Provider value={value}>
      {children}
      {canPreview && <StoppedResult inst={result} checking={checking} onClose={() => setPreview(null)} />}
      <InstanceDialog
        open={Boolean(dialog)}
        initial={dialog?.initial}
        preset={dialog?.preset}
        workdir={dialog?.workdir}
        device={dialog?.device ?? undefined}
        onClose={() => setDialog(null)}
        onSaved={(row) => {
          if (row?.id) s.rememberItem?.(row, dialog?.device ?? terminalDevice(row.id));
          s.reload();
          if (row) openSession(row.id);
        }}
      />
      <LogsDialog inst={logs} onClose={() => setLogs(null)} />
      {adding && <AddProjectDialog want={adding} onClose={() => setAdding(null)} />}
    </UiCtx.Provider>
  );
}

/** 一个会话行 / 会话顶栏的操作（打开、更多菜单）。 */
export function useActions(inst, canStart) {
  const s = useSessions();
  const ui = useSessionUi();
  return useInstanceActions(inst, { onChanged: s.reload, onRemember: s.rememberItem, onEdit: ui.edit, onLogs: ui.logs, onOpenHere: ui.openSession, onChangeSessions: ui.changeSessions, offline: s.offline(inst.id), canStart });
}

// ---------------- 侧栏：项目和会话 ----------------

/** 侧栏里的时间写短一点：刚刚、5 分钟、2 小时、3 天。 */
export function shortAgo(t, ms) {
  const m = Math.max(0, Math.round((Date.now() - ms) / 60000));
  if (m < 1) return t('sess.ago.now');
  if (m < 60) return t('sess.ago.m', { n: m });
  if (m < 1440) return t('sess.ago.h', { n: Math.round(m / 60) });
  return t('sess.ago.d', { n: Math.round(m / 1440) });
}

function StateDot({ state, title }) {
  const { t } = useTranslation();
  const label = title ?? t(`sess.state.${state}`);
  return <span className={`sdot sdot-${state}`} title={label} aria-label={label} role="img" />;
}

/** 项目的颜色（最近列表里区分项目用）：按项目键算一个色相，同一个项目每次一样 */
function projectHue(key) {
  // FNV-1a，再乘黄金分割取小数：名字只差一个字的项目颜色也拉得开
  let h = 0x811c9dc5;
  for (const c of key ?? '') h = Math.imul(h ^ c.charCodeAt(0), 0x01000193) >>> 0;
  return Math.round(((h * 0.618033988749895) % 1) * 360);
}

/**
 * 最近列表里一行下面的小字：项目（颜色点 + 名字）、哪台电脑、你上次输入是多久前。
 * `x` 是 SessionList 里合成的项目（key、p.name）。
 */
function RecentSub({ x, device, when, live }) {
  const { t } = useTranslation();
  return (
    <span className="srow-sub srow-proj">
      <span className="proj-dot" style={{ '--ph': projectHue(x.key) }} aria-hidden="true" />
      <span className="ellipsis">{x.p.name}</span>
      {device && <DeviceTag device={device} />}
      {when > 0 && <span className="srow-ago" title={live ? t('sess.input_at_tip') : undefined}>{shortAgo(t, when)}</span>}
    </span>
  );
}

/**
 * 一个会话。`attn`：等你处理（下面小字是项目，右边是要你做什么）；`recent`：最近列表里的一行（下面小字是项目和时间）。
 * 右边的时间是你上次在这里输入的时间（inputAt），不是 AI 最后输出的时间。
 */
function SessionRow({ inst, current, attn, recent = null }) {
  const me = useMe();
  const { t } = useTranslation();
  const devices = useDevices();
  const s = useSessions();
  const a = useActions(inst);
  const ui = useSessionUi();
  const rowMenu = () => {
    const extra = ui.listTabMenu(inst);
    return extra.length ? [...extra, 'sep', ...a.menu(true)] : a.menu(true);
  };
  // 启动失败：红点，悬停看原因
  const state = inst.error && !inst.running ? 'error' : sessionState(inst);
  const errorTitle = state === 'error' ? t(`instance.error.${inst.error}`, { defaultValue: t('instance.error.other') }) : undefined;
  const p = attn ? s.projectOf(inst) : null;
  const dev = (attn || recent) && devices.multi ? devices.byId(terminalDevice(inst.id)) : null;
  const when = inputAt(inst);
  const inspect = hasStoppedResult(inst);
  const checking = s.checkingSource(inst.id);
  const verified = (inspect || hasFocusAlert(inst)) && ui.readAllowed(inst) && (checking || (s.isFresh(inst.id) && !s.offline(inst.id)));
  const disabled = a.busy || !a.allowed || checking || (inspect && !verified);
  // Reading a result must never start its stopped process.
  const press = usePressActivate(inspect ? () => ui.previewResult(inst) : a.primary, disabled);
  // 电脑上右键：和右边“更多”一样的菜单
  const rc = useContextMenu(rowMenu);
  const title = sessionTitle(inst);
  const mine = customName(inst);
  const dir = sessionDir(inst);
  const tip = [
    title,
    mine && t('sess.my_name', { name: mine }),
    inst.created_by_name && t('sess.by.opened_by', { name: inst.created_by_name }),
    inst.fg && t('sess.running_cmd', { cmd: inst.fg }),
    inst.container ? `${inst.container.name}:${dir}` : dir,
    when > 0 && t('sess.last_input', { when: new Date(when).toLocaleString() }),
  ]
    .filter(Boolean)
    .join('\n');
  return (
    <div className={`srow ${attn ? 'srow-attn' : ''} ${recent ? 'srow-recent' : ''} ${current ? 'current' : ''}`} {...rc.bind}>
      <button type="button" className="srow-main" {...press} disabled={disabled} aria-current={current ? 'page' : undefined} title={tip}>
        <SessionIcon inst={inst} size={16} className="srow-icon" />
        <span className="srow-text">
          <span className="ellipsis">{title}</span>
          {attn && (
            <span className="srow-sub">
              <span className="ellipsis">{p?.name ?? baseName(dir)}</span>
              {dev && <DeviceTag device={dev} />}
            </span>
          )}
          {!attn && recent && <RecentSub x={recent} device={dev} when={when} live />}
        </span>
        {inst.created_by_name && <RowBy name={inst.created_by_name} mine={sessionOwner(inst) === me.member?.id} />}
        {a.busy ? (
          <Spinner size={13} />
        ) : attn ? (
          <span className="badge badge-warn srow-pill">{t(inst.chat?.pending ? `chat.badge_${inst.chat.pending}` : 'chat.badge_tui')}</span>
        ) : verified && !inspect ? (
          <span className="srow-pill badge badge-warn">{t('sess.focus.waiting')}</span>
        ) : (
          <>
            <StateDot state={state} title={errorTitle} />
            {when > 0 && !recent && <span className="srow-when">{shortAgo(t, when)}</span>}
          </>
        )}
      </button>
      <PopMenu items={rowMenu()} className="btn btn-plain btn-icon srow-more" />
      {rc.menu}
    </div>
  );
}

/** 谁开的（多人时，created_by_name 只在多人时才有）：自己开的标“我”。 */
function RowBy({ name, mine }) {
  const { t } = useTranslation();
  return (
    <span className={`srow-by ${mine ? 'mine' : ''}`} title={t('sess.by.opened_by', { name })}>
      {mine ? t('sess.by.me') : name}
    </span>
  );
}

/** 合并的项目里，一行是哪台电脑上的：电脑颜色的短名字（离线的灰着）。 */
function RowDevice({ device }) {
  const { t } = useTranslation();
  const devices = useDevices();
  const name = deviceName(t, device);
  return (
    <span className={`srow-dev ${device.online ? '' : 'off'}`} style={{ '--dc': deviceColor(devices, device.id) }} title={name}>
      {name}
    </span>
  );
}

/**
 * 侧栏里的对话记录：有绑定就回到原会话，未绑定才新建。两分钟内还在写的可能正开在别处，先去项目页看提示再选。
 * 离线电脑上的（上次看到的）只显示。
 */
function ConvSideRow({ p, conv, recent = null }) {
  const { t } = useTranslation();
  const { status } = useStatus();
  const { navigate } = useRouter();
  const s = useSessions();
  const ui = useSessionUi();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const off = Boolean(p.offline);
  const peek = () => navigate(`${projectPath(p)}&c=${encodeURIComponent(`${conv.agent}:${conv.id}`)}`);
  const go = async (fork = false) => {
    if (busy) return;
    if (conv.live && !conv.instance_id && !fork) return peek();
    setBusy(true);
    try {
      await ui.continueConv(p.device, conv, fork);
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  const hide = () =>
    deviceApi(p.device)
      .put('/history/marks', { agent: conv.agent, id: conv.id, hide: true })
      .then(
        () => {
          s.reloadFolders();
          toast(t('hist.hidden_done'));
        },
        (e) => toast(errorText(t, e), 'error'),
      );
  const linked = conv.instance_id && p.items.find(i => i.id === conv.instance_id);
  const bound = !off && linked && s.isFresh(linked.id) && linked;
  const inspect = linked && hasStoppedResult(linked);
  const disabled = busy || off || !status.account.allowed || Boolean(inspect && !bound);
  const press = usePressActivate(inspect ? () => ui.previewResult(linked) : () => go(), disabled);
  const when = conversationAt(conv);
  const menu = [
    { icon: Play, label: t(conv.instance_id ? 'hist.open_session' : 'hist.continue'), onClick: () => go(), disabled },
    CAN_FORK.includes(conv.agent) && { icon: Copy, label: t('hist.fork'), onClick: () => go(true), disabled },
    { icon: ListTree, label: t('sess.peek'), onClick: peek },
    'sep',
    { icon: EyeOff, label: t('hist.hide'), onClick: hide },
  ];
  const devices = useDevices();
  const rc = useContextMenu(() => !off && menu);
  const dev = recent && devices.multi ? devices.byId(p.device) : null;
  return (
    <div className={`srow srow-conv ${recent ? 'srow-recent' : ''} ${off ? 'srow-off' : ''}`} {...rc.bind}>
      <button type="button" className="srow-main" {...press} disabled={disabled} title={[conv.title, conv.last].filter(Boolean).join('\n')}>
        <LaunchIcon launch={conv.agent} size={16} className="srow-icon" />
        <span className="srow-text">
          <span className="ellipsis">{conv.title}</span>
          {recent && <RecentSub x={recent} device={dev} when={when} />}
        </span>
        {!busy && bound && <StateDot state={rowState(bound)} />}
        {busy ? <Spinner size={13} /> : when > 0 && !recent && <span className="srow-when">{shortAgo(t, when)}</span>}
      </button>
      {rc.menu}
      {!off && <PopMenu items={menu} className="btn btn-plain btn-icon srow-more" />}
    </div>
  );
}

/** 侧栏里草稿所在的项目最上面：“新会话 · 草稿”，点一下回到草稿的输入框。 */
function DraftSideRow() {
  const { t } = useTranslation();
  return (
    <div className="srow current srow-draft">
      <button type="button" className="srow-main" onClick={() => window.dispatchEvent(new Event('ll-draft-focus'))} aria-current="page">
        <span className="draft-tile" aria-hidden="true" />
        <span className="srow-text">
          <span className="ellipsis">{t('sess.new')}</span>
        </span>
        <span className="srow-when">{t('draft.tag')}</span>
      </button>
    </div>
  );
}

/**
 * 项目菜单里“直接新建”的几项。写明开出来的是对话界面还是终端：Claude Code、Codex 在能常驻的电脑上默认开对话界面，
 * 容器里是终端。
 */
export function quickLaunchItems(t, p, status, allowed, ui) {
  const chat = !p.container && Boolean(status.capabilities?.persistent);
  return QUICK_LAUNCHES.map((l) => ({
    icon: (x) => <LaunchIcon launch={l} {...x} />,
    label: t(`launch.${l}.title`),
    hint: l === 'shell' ? undefined : t(chat && CHAT_LAUNCHES.includes(l) ? 'sess.mode.chat' : 'sess.mode.term_short'),
    onClick: () => ui.quickCreate(p, l),
    disabled: !allowed,
  }));
}

/**
 * `host`：SSH 标签里保存的主机（地址显示在名字后面）；这台还没开着窗口时点一下就是连接。
 */
function ProjectRow({ p, x, open, onToggle, showDevice, host = null }) {
  const { t } = useTranslation();
  const { status } = useStatus();
  const devices = useDevices();
  const s = useSessions();
  const ui = useSessionUi();
  const dev = devices.multi ? devices.byId(p.device) : null;
  const rowItems = x ? [...x.live, ...x.rest].filter((r) => r.kind === 'inst' && !r.m.offline).map((r) => r.inst) : p.items;
  const collapsedSignal = open
    ? null
    : rowItems.some((i) => rowState(i) === 'attn')
      ? 'attn'
      : rowItems.some((i) => rowState(i) === 'error' || rowState(i) === 'failed')
        ? 'failed'
        : rowItems.some((i) => rowState(i) === 'done')
          ? 'done'
          : null;
  // 收起时：几个会话正在运行
  const liveN = open ? 0 : (x?.live?.length ?? 0);
  const pinned = p.pinned;
  const allowed = status.account.allowed && !p.offline && p.status !== 'missing';
  // 连 SSH 主机的会话按主机分组：+ 是再开一个连这台的窗口，菜单里去管理 SSH 主机
  const { navigate } = useRouter();
  const toast = useToast();
  const sshOpen = async (fresh) => {
    try {
      const id = await openSshHost(p.device, p.ssh.id, fresh);
      s.reload?.();
      ui.openSession(id);
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };
  const sshNew = () => sshOpen(true);
  // SSH 主机还没开着窗口：没有可展开的，点这一行就是连接
  const connect = Boolean(p.ssh && host && (x?.items ?? p.items).length === 0);
  const menu = p.ssh
    ? [
        { icon: connect ? Play : Plus, label: t(connect ? 'ssh.connect' : 'ssh.new_window'), onClick: sshNew, disabled: !allowed },
        { icon: Server, label: t('ssh.manage'), onClick: () => navigate('/ssh') },
      ]
    : [
    { head: t('sess.new') },
    ...quickLaunchItems(t, p, status, allowed, ui),
    'sep',
    !p.container && { icon: ListTree, label: t('sess.open_project'), onClick: () => ui.openProject(p) },
    !p.container && { icon: pinned ? PinOff : Pin, label: t(pinned ? 'sess.unpin' : 'sess.pin'), onClick: () => s.pinProject(p.device, p.workdir, !pinned) },
    !p.container && !p.quick && !p.unlisted && { icon: Trash2, label: t('sess.remove_project'), onClick: () => s.removeProject(p.device, p.workdir, p.id).catch(e => toast(errorText(t,e), 'error')), danger: true },
      ];
  const rc = useContextMenu(() => !p.offline && menu);
  return (
    <div {...rc.bind} className={`prow ${p.offline ? 'offline' : ''}`} style={dev ? { '--dc': deviceColor(devices, dev.id) } : undefined}>
      <button
        type="button"
        className="prow-main"
        onClick={connect ? () => allowed && sshOpen(false) : p.status === 'missing' ? () => ui.openProject(p) : onToggle}
        aria-expanded={connect ? undefined : open}
        title={`${connect ? `${t('ssh.connect')} · ` : ''}${p.ssh ? `${t('ssh.group', { name: p.ssh.name })}${host ? ` · ${sshAddr(host)}` : ''}` : p.container ? `${p.container.name}:${p.container.dir}` : p.workdir}${dev ? ` · ${deviceName(t, dev)}` : ''}`}
      >
        {connect ? <span className="prow-chev prow-nochev" aria-hidden="true" /> : <ChevronDown size={14} className="prow-chev" aria-hidden="true" />}
        {p.ssh ? <Server size={15} className="prow-folder" aria-label={t('ssh.group', { name: p.ssh.name })} /> : p.container ? <Container size={15} className="prow-folder" aria-label={t('sess.in_container', { name: p.container.name })} /> : <Folder size={15} className="prow-folder" aria-hidden="true" />}
        {host ? (
          <span className="grow prow-name">
            <span className="ellipsis">{p.name}</span>
            <span className="prow-addr ellipsis">{sshAddr(host)}</span>
          </span>
        ) : (
          <span className="ellipsis grow">{p.name}</span>
        )}
        {p.status === 'missing' && <AlertCircle size={14} aria-label={t('proj.missing')} />}
        {pinned && <Pin size={12} className="prow-pin" aria-label={t('sess.pinned')} />}
        {collapsedSignal && <StateDot state={collapsedSignal} />}
        {liveN > 0 && (
          <span className="prow-live" title={t('sess.live_n', { count: liveN })}>
            <span className="sdot sdot-run" aria-hidden="true" />
            {liveN}
          </span>
        )}
        {showDevice && dev && <DeviceTag device={dev} />}
        {p.offline && <span className="badge">{t('devices.offline')}</span>}
      </button>
      {rc.menu}
      {!p.offline && (
        <span className="prow-acts">
          <button type="button" className="btn btn-plain btn-icon" onClick={() => (p.ssh ? sshNew() : ui.draftIn(p))} disabled={!allowed} aria-label={p.ssh ? t(connect ? 'ssh.connect' : 'ssh.new_window') : t('draft.new_in', { name: p.name })} title={p.ssh ? t(connect ? 'ssh.connect' : 'ssh.new_window') : t('sess.new_plus')}>
            <Plus size={15} />
          </button>
          <PopMenu items={menu} hover className="btn btn-plain btn-icon" label={t('sess.project_menu')} />
        </span>
      )}
    </div>
  );
}

function DeviceHead({ device, count, open, onToggle }) {
  const { t } = useTranslation();
  const devices = useDevices();
  const [renaming, setRenaming] = useState(false);
  const links = useLinks();
  const state = linkState(device, links);
  const failure = linkFailure(device, links);
  return (
    <div className="dhead">
      <button type="button" className="dhead-main" onClick={onToggle} aria-expanded={open}>
        <DeviceAvatar device={device} size={26} dot links={links} />
        <span className="dhead-text">
          <b className="ellipsis">{deviceName(t, device)}</b>
          <span className="small muted">
            {[
              osLabel(device.os),
              device.shared ? (device.via_name ? t('shared.via_short', { name: device.via_name }) : t('shared.badge')) : null,
              state === 'online' ? t('devices.count', { count }) : linkLabel(t, device, links),
            ]
              .filter(Boolean)
              .join(' · ')}
          </span>
        </span>
        <ChevronDown size={14} className="prow-chev" aria-hidden="true" />
      </button>
      {failure && <button type="button" className="btn btn-plain btn-sm" onClick={failure.retry}
        title={t(`error:${failure.reason}`, { defaultValue: t('devices.unreachable_note') })}>{t('devices.retry')}</button>}
      {device.online && !device.shared && <PopMenu items={[{ icon: SlidersHorizontal, label: t('devices.rename'), onClick: () => setRenaming(true) }]} className="btn btn-plain btn-icon dhead-more" />}
      {renaming && (
        <RenameDeviceDialog
          device={device}
          onClose={() => setRenaming(false)}
          onDone={() => {
            setRenaming(false);
            setTimeout(() => devices.reload?.(), 1500);
          }}
        />
      )}
    </div>
  );
}

/** 还没开着窗口的 SSH 主机：当成一个空的“项目”放进 SSH 标签（ProjectRow 点一下就连）。 */
function sshHostEntry(h) {
  const p = { key: `sshhost:${h.device ?? ''}:${h.id}`, device: h.device ?? null, workdir: `ssh://${h.id}`, name: h.name, ssh: { id: h.id, name: h.name }, launch: 'custom', items: [], convs: [], total: 0 };
  return { key: p.key, p, live: [], rest: [], count: 0, items: [], pinned: false, active: false, used: 0, convAt: 0 };
}

/** 搜以前的对话：标题、你说的最后一句、分支、工具。 */
function convMatcher(q, t) {
  const words = q.trim().toLowerCase().split(/\s+/).filter(Boolean);
  return (c) => {
    const hay = [c.title, c.last, c.branch, c.agent, t(`launch.${c.agent}.title`)].filter(Boolean).join(' ').toLowerCase();
    return words.every((w) => hay.includes(w));
  };
}

/** 搜索：名称、文件夹、类型、命令都算。 */
function matcher(q, t) {
  const words = q.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return null;
  return (i) => {
    const hay = [i.agent_title, i.name, i.workdir, i.container?.name, i.container?.dir, i.command, i.launch, t(`launch.${i.launch}.title`)].filter(Boolean).join(' ').toLowerCase();
    return words.every((w) => hay.includes(w));
  };
}

const STATUS = ['all', 'attn', 'running'];
const GROUPS = ['project', 'recent', 'device'];
// “最近”里列多少个，再多的去“以前的对话”
const RECENT_SHOW = 60;

/** 点到外面、按 Esc 时关掉弹出的筛选。 */
function usePopover() {
  const [open, setOpen] = useState(false);
  useLayer(open, () => setOpen(false), { history: touchUi });
  const ref = useRef(null);
  useEffect(() => {
    if (!open) return undefined;
    const down = (e) => !ref.current?.contains(e.target) && setOpen(false);
    const key = (e) => e.key === 'Escape' && setOpen(false);
    document.addEventListener('pointerdown', down);
    document.addEventListener('keydown', key);
    return () => {
      document.removeEventListener('pointerdown', down);
      document.removeEventListener('keydown', key);
    };
  }, [open]);
  return { open, setOpen, ref };
}

/**
 * 统一设备范围切换器：单击切换「全部电脑」或某一台电脑，同步会话列表、新建会话默认目标、助理目标设备与工具页。
 * 底部直接提供「只看本机 / 只看这台电脑」开关和「添加共享电脑」。
 */
function DeviceScopeSwitcher({ online, onOnline, counts, attnCounts }) {
  const { t } = useTranslation();
  const { navigate } = useRouter();
  const devices = useDevices();
  const links = useLinks();
  const { open, setOpen, ref } = usePopover();
  const [q, setQ] = useState('');
  if (!devices.multi && !devices.localOnly) return null;
  const scope = devices.scope ?? 'all';
  const isAll = !devices.localOnly && scope === 'all';
  const current = !isAll ? devices.byId(devices.pinned ?? scope) : null;
  const totalCount = Object.values(counts).reduce((a, b) => a + b, 0);
  const totalAttn = Object.values(attnCounts).reduce((a, b) => a + b, 0);
  const failure = current && linkFailure(current, links);
  const label = devices.localOnly
    ? (current ? deviceName(t, current) : t('devices.local_only'))
    : isAll
      ? t('sess.all_devices')
      : deviceName(t, current);
  const words = q.trim().toLowerCase();
  const shown = devices.items.filter((d) => !words || [deviceName(t, d), d.os, osLabel(d.os)].filter(Boolean).join(' ').toLowerCase().includes(words));
  const pick = (next) => {
    devices.setScope(next);
    setOpen(false);
  };
  return (
    <div className="sscope" ref={ref}>
      <button type="button" className={`sscope-btn ${!isAll || online ? 'on' : ''}`} onClick={() => setOpen(!open)} aria-expanded={open} aria-haspopup="dialog">
        {current ? <DeviceAvatar device={current} size={18} dot links={links} /> : <Laptop size={15} aria-hidden="true" />}
        <span className="sscope-label ellipsis">{label}</span>
        {devices.localOnly && <span className="sscope-tag">{t(devices.pinned ? 'devices.only_this_short' : 'devices.local_only')}</span>}
        {!devices.localOnly && isAll && (
          <span className="sscope-meta">
            {online ? t('sess.online_only_short') : t('sess.n_devices', { count: devices.items.length })}
          </span>
        )}
        {!devices.localOnly && !isAll && current && (
          <span className="sscope-meta">{linkLabel(t, current, links)}</span>
        )}
        <ChevronDown size={14} className="sscope-chev" aria-hidden="true" />
      </button>
      {!devices.localOnly && (!isAll || online) && (
        <button
          type="button"
          className="sscope-reset"
          onClick={() => {
            devices.setScope('all');
            onOnline(false);
          }}
          aria-label={t('sess.filter_clear')}
          title={t('sess.all_devices')}
        >
          <X size={13} />
        </button>
      )}
      {open && (
        <div className="sfilter-pop sscope-pop" role="dialog" aria-label={t('sess.dev_filter')}>
          {failure && <div className="slist-warn">
            <span className="grow">{t(`error:${failure.reason}`, { defaultValue: t('devices.unreachable_note') })}</span>
            <button type="button" className="link-button" onClick={failure.retry}>{t('devices.retry')}</button>
          </div>}
          {!devices.localOnly && devices.items.length > 6 && (
            <label className="slist-search sfilter-search">
              <Search size={14} aria-hidden="true" />
              <input type="search" value={q} onChange={(e) => setQ(e.target.value)} placeholder={t('sess.dev_search')} aria-label={t('sess.dev_search')} spellCheck={false} autoFocus={!isTouch()} />
            </label>
          )}
          {!devices.localOnly && devices.multi && (
            <button type="button" className={`sfilter-row ${isAll ? 'picked' : ''}`} role="menuitemradio" aria-checked={isAll} onClick={() => pick('all')}>
              <Check size={14} aria-hidden="true" style={{ visibility: isAll ? 'visible' : 'hidden' }} />
              <Laptop size={16} aria-hidden="true" />
              <span className="grow">{t('sess.all_devices')}</span>
              {totalAttn > 0 && <span className="sscope-attn">{totalAttn}</span>}
              <span className="sfilter-count">{totalCount}</span>
            </button>
          )}
          {!devices.localOnly && (
            <div className="sfilter-list">
              {shown.map((d) => {
                const on = !isAll && scope === d.id;
                const state = linkState(d, links);
                const devAttn = attnCounts[d.id] ?? 0;
                return (
                  <button key={d.id} type="button" className={`sfilter-row ${on ? 'picked' : ''}`} role="menuitemradio" aria-checked={on} onClick={() => pick(d.id)}>
                    <Check size={14} aria-hidden="true" style={{ visibility: on ? 'visible' : 'hidden' }} />
                    <DeviceAvatar device={d} size={20} dot links={links} />
                    <span className="grow sfilter-name">
                      <span className="ellipsis">{deviceName(t, d)}</span>
                      <span className="sfilter-sub ellipsis">
                        {[
                          osLabel(d.os),
                          d.shared ? (d.via_name ? t('shared.via_short', { name: d.via_name }) : t('shared.badge')) : null,
                          state === 'online' ? t('devices.online') : linkLabel(t, d, links),
                        ]
                          .filter(Boolean)
                          .join(' · ')}
                      </span>
                    </span>
                    {devAttn > 0 && <span className="sscope-attn">{devAttn}</span>}
                    <span className="sfilter-count">{counts[d.id] ?? 0}</span>
                  </button>
                );
              })}
              {shown.length === 0 && <p className="slist-note">{t('sess.no_match')}</p>}
            </div>
          )}
          {!devices.localOnly && devices.multi && isAll && (
            <label className="sfilter-toggle">
              <input type="checkbox" checked={online} onChange={(e) => onOnline(e.target.checked)} />
              {t('sess.online_only')}
            </label>
          )}
          {devices.canLocalOnly && <LocalOnlyToggle />}
          {!devices.localOnly && (
            <button
              type="button"
              className="device-menu-foot small"
              onClick={() => {
                setOpen(false);
                navigate('/devices?add=shared');
              }}
            >
              <Plus size={14} aria-hidden="true" />
              {t('shared.add_button')}
            </button>
          )}
        </div>
      )}
    </div>
  );
}

/**
 * 看法：项目（按项目分组）/ 最近（不分项目，按你最近用过排）/ 电脑（多台电脑时，按电脑分组）。记在浏览器里，下次还是这个。
 */
function ViewSwitch({ value, onChange, multi }) {
  const { t } = useTranslation();
  return (
    <div className="seg seg-sm slist-views" role="group" aria-label={t('sess.group_label')}>
      {GROUPS.filter((g) => g !== 'device' || multi).map((g) => (
        <button key={g} type="button" aria-pressed={value === g} onClick={() => onChange(g)} title={t(`sess.view_tip.${g}`)}>
          {t(`sess.view.${g}`)}
        </button>
      ))}
    </div>
  );
}

/** 状态筛选：全部 / 等你处理 / 正在运行 / 停了的和以前的对话。 */
/** 现在用的操作员名字，改了跟着变。 */

/**
 * 按谁开的看：全部 / 只看我的 / 某个成员。只在多人时出现（一个人用时没有“谁开的”）。
 */
function PersonFilter({ value, onChange, people, me }) {
  const { t } = useTranslation();
  const { open, setOpen, ref } = usePopover();
  const on = value !== '';
  const label = value === ME ? t('sess.by.mine') : people.find(([id]) => id === value)?.[2] || (on ? value : t('sess.by.all'));
  const pick = (v) => {
    onChange(v);
    setOpen(false);
  };
  return (
    <div className="sfilter" ref={ref}>
      <button type="button" className={`sfilter-chip ${on ? 'on' : ''}`} onClick={() => setOpen(!open)} aria-expanded={open} aria-haspopup="dialog">
        <Users size={14} aria-hidden="true" />
        <span className="ellipsis">{label}</span>
        <ChevronDown size={13} aria-hidden="true" />
      </button>
      {on && (
        <button type="button" className="sfilter-clear" onClick={() => onChange('')} aria-label={t('sess.filter_clear')} title={t('sess.filter_clear')}>
          <X size={12} />
        </button>
      )}
      {open && (
        <div className="sfilter-pop" role="dialog" aria-label={t('sess.by.title')}>
          <button type="button" className="sfilter-row" role="menuitemradio" aria-checked={value === ''} onClick={() => pick('')}>
            <Check size={14} aria-hidden="true" style={{ visibility: value === '' ? 'visible' : 'hidden' }} />
            <span className="grow">{t('sess.by.all')}</span>
          </button>
          <button type="button" className="sfilter-row" role="menuitemradio" aria-checked={value === ME} disabled={!me} onClick={() => pick(ME)}>
            <Check size={14} aria-hidden="true" style={{ visibility: value === ME ? 'visible' : 'hidden' }} />
            <span className="grow ellipsis">{t('sess.by.mine')}</span>
          </button>
          {people
            .filter(([id]) => id !== me)
            .map(([id, c, name]) => (
              <button key={id} type="button" className="sfilter-row" role="menuitemradio" aria-checked={value === id} onClick={() => pick(id)}>
                <Check size={14} aria-hidden="true" style={{ visibility: value === id ? 'visible' : 'hidden' }} />
                <span className="grow ellipsis">{name}</span>
                <span className="sfilter-count">{c}</span>
              </button>
            ))}
        </div>
      )}
    </div>
  );
}

function StatusFilter({ value, onChange, attnCount = 0 }) {
  const { t } = useTranslation();
  return (
    <div className="seg seg-sm slist-status" role="group" aria-label={t('sess.filters')}>
      {STATUS.map((k) => (
        <button key={k} type="button" aria-pressed={value === k} onClick={() => onChange(k)} title={t(`sess.status.${k}`)}>
          <span>{t(`sess.status_short.${k}`)}</span>
          {k === 'attn' && attnCount > 0 && <span className="sstatus-count">{attnCount}</span>}
        </button>
      ))}
    </div>
  );
}

/** 项目和会话列表（电脑上的会话栏、手机首页共用）：标题、搜索、电脑和状态筛选，下面是等你处理、项目。 */
/** Search the rows already loaded, independent of the user's saved grouping. */
function SessionSearchResults({ listRef, searchRef, rows, projects, currentId, emptyState }) {
  const { t } = useTranslation();
  const [limit, setLimit] = useState(30);
  const [projectLimit, setProjectLimit] = useState(4);
  const followKeys = (e) => {
    if (e.nativeEvent.isComposing || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
    const items = [...e.currentTarget.querySelectorAll('.srow-main:not(:disabled), .sdisc-project')];
    const i = items.indexOf(e.target);
    if (i < 0 || !['ArrowDown', 'ArrowUp', 'Escape'].includes(e.key)) return;
    e.preventDefault();
    if (e.key === 'Escape' || (e.key === 'ArrowUp' && i === 0)) searchRef.current?.focus();
    else items[Math.min(items.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1))]?.focus();
  };
  return (
    <section ref={listRef} className="sdisc-results" aria-label={t('sess.find.title')} onKeyDown={followKeys}>
      {rows.length || projects.length
        ? <div className="sdisc-caption" role="status">{t('sess.find.summary', { n: rows.length })}</div>
        : emptyState}
      {rows.slice(0, limit).map((r) => {
        const key = JSON.stringify([r.m.key, r.kind, r.key]);
        return r.kind === 'inst'
          ? <SessionRow key={key} inst={r.inst} current={r.inst.id === currentId} recent={r.x} />
          : <ConvSideRow key={key} p={r.m} conv={r.conv} recent={r.x} />;
      })}
      {rows.length > limit && <button type="button" className="slist-more" onClick={() => setLimit(n => n + 30)}>{t('sess.find.more', { n: Math.min(30, rows.length - limit) })}</button>}
      {projects.length > 0 && (
        <div className="sdisc-projects">
          <h3 className="slist-label">{t('sess.projects')}</h3>
          {projects.slice(0, projectLimit).map((p) => <Link key={p.key} to={projectPath(p)} className="sdisc-project">
            <Folder size={14} aria-hidden="true" /><span className="ellipsis" title={p.workdir}>{p.name}</span>
            {p.device && <ProjectHitDevice id={p.device} />}<ChevronRight size={13} aria-hidden="true" />
          </Link>)}
          {projects.length > projectLimit && <button type="button" className="slist-more" onClick={() => setProjectLimit(n => n + 10)}>{t('sess.find.more', { n: Math.min(10, projects.length - projectLimit) })}</button>}
        </div>
      )}
    </section>
  );
}

// 缓存和目录只用于选出需要重新读取的电脑，不能替代实时会话状态。
function useInstanceWarmup(s, show, sources) {
  const batch = useRef(null);
  useLayoutEffect(() => {
    batch.current = show ? { controller: new AbortController(), requested: new Set() } : null;
    const open = batch.current;
    return () => open?.controller.abort();
  }, [show, s.focusScope]);
  useEffect(() => {
    const open = batch.current;
    if (!open || open.controller.signal.aborted) return;
    for (const dev of sources) {
      if (open.requested.size >= 3) break;
      if (open.requested.has(dev)) continue;
      open.requested.add(dev);
      s.warmFocusSource(dev, open.controller.signal);
    }
  });
}

function hasStoppedResult(inst) {
  return !inst.running && !inst.task_alive && ['done', 'failed', 'error'].includes(focusState(inst));
}

function focusLabel(t, inst, state) {
  if (state === 'done') return t(inst.chat?.board === 'ended' ? 'sess.focus.result' : 'sess.focus.previous_result');
  if (state === 'failed') return t('sess.focus.failed');
  if (state === 'error') return t('sess.state.error');
  if (state === 'attn') return t('sess.focus.waiting');
  return t(`sess.state.${state}`);
}

function focusSummary(t, inst, state) {
  const c = inst.chat;
  if (inst.super_blocked > 0) return t('sess.focus.blocked', { n: inst.super_blocked });
  if (inst.super_open > 0 && state === 'working') return t('sess.focus.subtasks', { n: inst.super_open });
  if (state === 'error') return t(`instance.error.${inst.error}`, { defaultValue: t('instance.error.other') });
  if (state === 'done' || state === 'failed') {
    const turn = c?.board === 'ended' ? c.turn : c?.previous?.at(-1);
    return turn?.error || turn?.summary || '';
  }
  return c?.pending === 'permission' ? '' : boardSummary(t, inst).text;
}

function StoppedResult({ inst, checking, onClose }) {
  const { t } = useTranslation();
  const ui = useSessionUi();
  const target = focusTarget(useSessions(), inst);
  const actions = useActions(inst, () => ui.canFocus(target, false));
  const { busy, act } = useFocusActions();
  const display = inst.focus?.seen ? {...inst, focus:{...inst.focus,seen:false}} : inst;
  const state = focusState(display);
  const time = focusTime(display);
  const locked = checking || !!busy || actions.busy;
  return (
    <Modal open onClose={onClose} title={focusLabel(t, inst, state)} className="sdisc-result">
      <strong>{sessionTitle(inst) || t('sess.tab.sessions')}</strong>
      <p className="muted">{[t(inst.focus?.index != null ? 'sess.focus.previous_result' : 'sess.state.stopped'), time && clockAt(time)].filter(Boolean).join(' · ')}</p>
      <p className="sdisc-result-text">{focusSummary(t, inst, state) || t('sess.focus.no_summary')}</p>
      <div className="modal-actions">
        <Button variant="plain" onClick={onClose}>{t('action.close')}</Button>
        {!inst.running && actions.write && actions.allowed && <Button variant="plain" disabled={locked} onClick={actions.openHere}>
          {t('instance.start_open')}
        </Button>}
        {actions.write && inst.focus?.id && <Button disabled={locked} onClick={async () => {
          if (await act(inst, inst.focus.seen || inst.focus.until ? 'restore' : 'seen')) onClose();
        }}>{t(inst.focus.seen ? 'sess.focus.unread' : inst.focus.until ? 'sess.focus.restore' : 'sess.focus.seen')}</Button>}
      </div>
    </Modal>
  );
}

function focusTarget(s, inst) {
  const dev = s.focusSource(inst.id);
  return { id: inst.id, dev, version: inst.focus?.id, scope: s.sourceToken(dev), created: inst.created_at };
}

function useFocusActions() {
  const ui = useSessionUi();
  const { t } = useTranslation();
  const toast = useToast();
  const s = useSessions();
  const [busy, setBusy] = useState(null);
  const act = async (items, action) => {
    if (busy) return;
    const targets = [items].flat().map(i => focusTarget(s, i))
      .filter(x => x.version && x.dev !== undefined && ui.canFocus(x, false));
    if (!targets.length) return;
    const apply = async (list, verb) => {
      const done = [];
      let failure;
      for (let i=0;i<list.length;i+=4) {
        await Promise.all(list.slice(i,i+4).map(async x=>{
          try {
            await deviceApi(x.dev).post('/instances/'+encodeURIComponent(x.id)+'/focus',{id:x.version,action:verb},
              { canSend: () => ui.canFocus(x, verb === 'restore') });
            done.push(x);
          } catch (e) { failure=e; }
        }));
      }
      s.reload();
      if (failure) toast(errorText(t,failure),'error');
      return done;
    };
    setBusy(targets[0].id);
    try {
      const done = await apply(targets,action);
      if (action==='seen' && done.length) toast(t('sess.focus.ack',{n:done.length}),'ok',
        {label:t('sess.undo'),onClick:()=>apply(done,'restore')});
      return done.length > 0;
    } finally { setBusy(null); }
  };
  return { busy, act };
}

// Progress is opt-in. Only explicit actions acknowledge a result.
function SessionFocusShelf({ review, working, recent, later, read, contextOf, open, initial }) {
  const { t } = useTranslation();
  const me = useMe();
  const s = useSessions();
  const ui = useSessionUi();
  const { busy, act } = useFocusActions();
  const [picked, pick] = useState(initial);
  const [answer, setAnswer] = useState(null);
  const [limit, setLimit] = useState(3);
  const groups = {
    waiting: review.filter(r => r.state === 'attn'),
    results: review.filter(r => r.state !== 'attn'),
    running: working,
    read,
    later,
  };
  const selected = picked && groups[picked].length ? picked :
    picked === '' ? '' : groups.waiting.length ? 'waiting' : groups.results.length ? 'results' :
    groups.running.length ? 'running' : groups.later.length ? 'later' : groups.read.length ? 'read' : '';
  const rows = groups[selected] ?? [];
  const shown = rows.slice(0, limit);
  // Bind the undo receipt to each displayed request version and original device.
  const shownResults = selected==='results' ? shown.map(r=>r.inst).filter(i=>i.focus?.id && can(me,'write_session',i)) : [];
  const entry = ({ inst, state }) => {
    const pending = inst.chat?.pending;
    const status = state === 'attn' && ['permission', 'question', 'plan'].includes(pending)
      ? t(`chat.badge_${pending}`) : focusLabel(t, inst, state);
    const earlier = inst.focus?.previous ? [] : inst.chat?.previous || [];
    const summary = focusSummary(t, inst, state);
    const title = sessionTitle(inst) || t('sess.tab.sessions');
    const canAct = inst.focus?.id && can(me, 'write_session', inst);
    const checking = s.checkingSource(inst.id);
    const question = canAct && inst.chat?.attn?.kind === 'question' && inst.chat.attn.pending_id && inst.chat.attn.options?.length > 0;
    const answering = question && answer === inst.focus.id;
    const when = inst.focus?.until ? clockAt(inst.focus.until) : focusTime(inst) ? shortAgo(t, focusTime(inst)) : '';
    const actions = selected === 'read' ? ['unread'] : selected === 'later' ? ['restore'] : state === 'attn' ? ['later'] : ['seen', 'later'];
    if (inst.focus?.hour && selected !== 'later' && selected !== 'read') actions.push('hour');
    return (
      <div className="sdisc-focus-entry" key={JSON.stringify([inst.id, inst.focus?.id])}>
        <button type="button" className="sdisc-focus-row" data-state={state} disabled={checking} onClick={() => open(inst.id, inst.focus?.id)}>
          <span className="sdisc-focus-dot" aria-hidden="true" />
          <span className="sdisc-copy">
            <strong className="ellipsis">{title}</strong>
            <small className="ellipsis">{[status, contextOf(inst), when].filter(Boolean).join(' · ')}</small>
            {earlier.length>0 && <small>{t('sess.focus.earlier',{n:earlier.length})}</small>}
            {summary && <span className="sdisc-summary" title={summary}>{summary}</span>}
          </span>
          <ChevronRight size={14} aria-hidden="true" />
        </button>
        {answering && <AttnPeek key={answer} id={inst.id} attn={inst.chat.attn} agent={inst.chat.agent || inst.launch} launch={inst.launch}
          compact checking={checking} canSend={() => ui.canFocus(focusTarget(s, inst), false)} />}
        {canAct && <div className="sdisc-focus-actions">
          {question && <button type="button" className="sdisc-focus-link" aria-expanded={!!answering}
            onClick={() => setAnswer(answering ? null : inst.focus.id)}>{t(answering ? 'sess.focus.less' : 'sess.focus.answer')}</button>}
          {actions.map(a => <button key={a} type="button" disabled={checking || !!busy} className="sdisc-focus-link"
            aria-label={t(`sess.focus.${a}`) + ' · ' + title} onClick={() => act(inst, a === 'unread' ? 'restore' : a)}>{t(`sess.focus.${a}`)}</button>)}
        </div>}
      </div>
    );
  };
  return (
    <section className="sdisc-focus" aria-label={t('sess.focus.label')}>
      <div className="sdisc-groups">
        {Object.entries(groups).map(([key, list]) => list.length > 0 && (
          <button key={key} type="button" className="sdisc-focus-link" aria-expanded={key === selected}
            onClick={() => { pick(selected === key ? '' : key); setLimit(3); }}>
            {t(`sess.focus.${key === 'later' ? 'snoozed' : key}`)} <b>{list.length}</b>
          </button>
        ))}
      </div>
      {shown.map(entry)}
      {shownResults.length>1 && <button type="button" className="sdisc-focus-link" disabled={!!busy || shownResults.some(i => s.checkingSource(i.id))}
        onClick={()=>act(shownResults,'seen')}>{t('sess.focus.batch',{n:shownResults.length})}</button>}
      {rows.length > 3 && <button type="button" className="sdisc-focus-link" onClick={() => setLimit(n => n >= rows.length ? 3 : n + 5)}>
        {limit >= rows.length ? t('sess.focus.less') : t('sess.find.more', { n: Math.min(5, rows.length - limit) })}
      </button>}
      {recent && !shown.some(r => r.inst.id === recent.id) && (
        <button type="button" className="sdisc-resume" onClick={() => open(recent.id)}>
          <History size={17} aria-hidden="true" />
          <span className="sdisc-copy"><small>{t('sess.find.resume')}</small><strong className="ellipsis">{sessionTitle(recent) || t('sess.tab.sessions')}</strong></span>
          <ChevronRight size={14} aria-hidden="true" />
        </button>
      )}
    </section>
  );
}

function ProjectHitDevice({ id }) {
  const devices = useDevices();
  const device = devices.byId(id);
  return devices.multi && device ? <RowDevice device={device} /> : null;
}

export function SessionList({ currentId, onCollapse, home = false }) {
  const links = useLinks();
  const { t } = useTranslation();
  const { navigate, search } = useRouter();
  const devices = useDevices();
  const s = useSessions();
  const ui = useSessionUi();
  const { status: access } = useStatus();
  const [reviewOpen, setReviewOpen] = useState(null);
  useEffect(() => {
    // The CSS-hidden sidebar also renders on phones. Its portal would open a second dialog.
    if (!home || new URLSearchParams(search).get('progress') !== '1') return;
    setReviewOpen('alerts');
    navigate('/', { replace: true });
  }, [home, search, navigate]);
  const searchRef = useRef(null);
  const resultsRef = useRef(null);
  const [query, setQueryState] = useState(() => readStore(sessionStorage, QUERY_KEY, ''));
  const setQuery = (q) => {
    setQueryState(q);
    writeStore(sessionStorage, QUERY_KEY, q);
  };
  const [preferredGroup, setGroupByState] = useState(() => {
    const v = readStore(localStorage, GROUP_KEY, 'project');
    return GROUPS.includes(v) ? v : 'project';
  });
  const setGroupBy = (v) => {
    setGroupByState(v);
    writeStore(localStorage, GROUP_KEY, v);
  };
  const tabs = SIDE_TABS;
  const [rawTab, setTabState] = useState(() => {
    const v = readStore(localStorage, TAB_KEY, 'sessions');
    return SIDE_TABS.includes(v) ? v : 'sessions';
  });
  const tab = tabs.includes(rawTab) ? rawTab : 'sessions';
  const setTab = (v) => {
    setTabState(v);
    writeStore(localStorage, TAB_KEY, v);
  };
  const ssh = tab === 'ssh';
  const sshHosts = useSshHosts(ssh);
  // 打开的会话换成另一个标签下的（快速切换、标签栏、通知里点开的）：跟过去，侧栏里看得到它；刚打开页面时不跟，照记住的
  const cur = currentId ? s.items.find((i) => i.id === currentId) : null;
  const curTab = cur ? (sshHostOf(cur) ? 'ssh' : 'sessions') : null;
  const followed = useRef(undefined);
  useEffect(() => {
    if (!curTab || followed.current === currentId) return;
    const first = followed.current === undefined;
    followed.current = currentId;
    if (!first && curTab !== tab) setTab(curTab);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentId, curTab]);
  // 新会话的草稿在“会话”下面
  useEffect(() => {
    if (ui.draftAt && tab === 'ssh') setTab('sessions');
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ui.draftAt]);
  const [onlineOnly, setOnlineState] = useState(() => readStore(localStorage, ONLINE_KEY, false) === true);
  const setOnline = (v) => {
    setOnlineState(v);
    writeStore(localStorage, ONLINE_KEY, v);
  };
  const [status, setStatusState] = useState(() => {
    const v = readStore(sessionStorage, STATUS_KEY, 'all');
    return STATUS.includes(v) ? v : 'all';
  });
  const setStatus = (v) => {
    setStatusState(v);
    writeStore(sessionStorage, STATUS_KEY, v);
  };
  const meCtx = useMe();
  const me = meCtx.member?.id ?? '';
  const [byState, setByState] = useState(() => {
    const v = readStore(sessionStorage, BY_KEY, '');
    return typeof v === 'string' ? v : '';
  });
  const setBy = (v) => {
    setByState(v);
    writeStore(sessionStorage, BY_KEY, v);
  };
  // 谁开了几个：[成员 id, 个数, 名字]（多人时才有 created_by_name）；一个人用时不显示这个筛选
  const people = [
    ...s.items.reduce((m, i) => (i.created_by_name ? m.set(sessionOwner(i), [(m.get(sessionOwner(i))?.[0] ?? 0) + 1, i.created_by_name]) : m), new Map()),
  ]
    .map(([id, [n, name]]) => [id, n, name])
    .sort((a, b) => b[1] - a[1] || a[2].localeCompare(b[2]));
  const signing = !meCtx.solo;
  const by = !signing ? '' : byState === ME ? me : byState;
  // 折叠：用户点过的记住；没点过的，只展开最近用过的 3 个、有会话在等你的和正开着的那个，其他收起
  // （收起的项目行上照样显示几个在运行、有没有在等你，不会漏看）
  const [archives, setArchives] = useState(false);
  const [cleanup, setCleanup] = useState(false);
  // 项目里展开了更多会话或历史对话的（只记在这次打开的页面里）
  const [expand, setExpand] = useState({});
  const [expandConv, setExpandConv] = useState({});
  const [showAllConv, setShowAllConv] = useState({});
  const [fold, setFoldState] = useState(() => readStore(localStorage, FOLD_KEY, {}));
  const setFold = (key, open) =>
    setFoldState((f) => {
      const next = { ...f, [key]: open };
      writeStore(localStorage, FOLD_KEY, next);
      return next;
    });
  const isOpen = (x) => fold[x.key] ?? (topKeys.has(x.key) || x.items.some((i) => i.id === currentId || sessionState(i) === 'attn'));
  const indexedQuery = sessionQuery(query);
  const listSearch = !ssh && !!indexedQuery;
  const match = matcher(query, t);
  const convMatch = convMatcher(query, t);
  const multi = devices.multi;
  const scope = multi ? (devices.scope ?? 'all') : 'all';
  const scopedSingle = multi && scope !== 'all';
  const groupBy = preferredGroup === 'device' && (!multi || scopedSingle) ? 'project' : preferredGroup;
  const picked = scopedSingle ? [scope] : [];
  const devOk = (dev) => !multi || (scopedSingle ? dev === scope : (!onlineOnly || devices.byId(dev)?.online));
  // 状态筛选：「关注」涵盖等你处理、失败与未读完成；「运行」只看运行中
  const byOk = (i) => !by || sessionOwner(i) === by;
  const rank = (entry, m) => {
    const dev = multi && m?.device ? devices.byId(m.device) : null;
    const agent = entry.inst?.tool || entry.inst?.launch || entry.conv?.agent;
    return rankListEntry(indexedQuery, entry, m, dev ? deviceName(t, dev) : '', agent ? t(`launch.${agent}.title`, { defaultValue: agent }) : '');
  };
  const matchesProject = (m) => sessionRank(indexedQuery, m.name, [m.workdir, m.container?.name]) !== null;
  const matchesInstance = (i, m) => byOk(i) && (!match || (listSearch ? rank({ inst: i }, m) !== null : match(i)));
  // 以前的对话没有签名：按人看时不列
  const [foldStopped, setFoldStopped] = useState(false);
  // A view preference, never an archive operation. Explicit searches and filters reveal matches.
  const defaultView = !ssh && !match && status === 'all' && !by && (!multi || (!scopedSingle && !onlineOnly));
  const foldable = new Set();
  const canFoldRow = i => defaultView && i.id !== currentId && !s.pinnedTabs?.includes(i.id) &&
    ui.readAllowed(i) && !s.offline(i.id) && s.isFresh(i.id) && canFoldSession(i);
  const restOk = status === 'all';
  const filtering = Boolean(match) || status !== 'all' || Boolean(by);
  // 搜索、按状态筛选时项目默认都展开（符合的都看得到），点了也能收起；只记在这一次筛选里，不改平时的折叠
  const [filterFold, setFilterFold] = useState({});
  const filterKey = `${query.trim()}|${status}|${by}`;
  const [seenFilter, setSeenFilter] = useState(filterKey);
  if (seenFilter !== filterKey) {
    setSeenFilter(filterKey);
    setFilterFold({});
  }
  const mine = s.sessionGroups.filter((p) => devOk(p.device) && isSshProject(p) === ssh)
    .map(p => p.quick ? { ...p, name: t('draft.quick') } : p);
  const globalProgress = sessionProgress(s);
  const progress = scope === 'all' ? globalProgress : sessionProgress(s, scope);
  const matching = new Set();
  for (const m of mine) {
    if (!m.offline) for (const i of m.items) {
      if (ui.readAllowed(i) && matchesInstance(i, m)) matching.add(i.id);
    }
  }
  const { rows: attention, count: focusCount } = buildAttentionRows(mine,
    i => progress.alerts.has(i.id) && matching.has(i.id), i => focusTime(i) || inputAt(i));
  const instOk = (i, m) => matchesSessionStatus(i, status) && matchesInstance(i, m);
  const groups = mine.filter(p => !p.unlisted || listSearch || groupBy === 'recent' || filtering);
  const byAt = (a, b) => b.at - a.at;
  const projects = groups
    .map((m) => {
      const group = { key: m.key, p: m, items: m.items, pinned: m.pinned, active: m.active, used: m.used, convAt: m.convAt };
      if (status === 'attn') {
        const live = attention.get(m) ?? [];
        return { ...group, live, rest: [], count: live.length };
      }
      const e = projectEntries(m);
      const tag = (r) => ({ ...r, m });
      const live = e.live.map(tag).filter((r) => instOk(r.inst, m));
      // 当前页之外的旧会话仍能按名字搜索或在当前标签定位，不重复计入项目总数。
      const earlier = listSearch || by ? e.paged : e.paged.filter(r => r.inst.id === currentId);
      const { ids: foldIds, rows: visibleRest } = foldListRest([...e.rest, ...earlier], i => !m.offline && canFoldRow(i), foldStopped);
      for (const id of foldIds) foldable.add(id);
      const rest = restOk ? visibleRest.map(tag).filter((r) => (r.kind === 'inst' ? instOk(r.inst, m) : !by && (!match || (listSearch ? rank(r, m) !== null : convMatch(r.conv))))) : [];
      return { ...group, live, rest: rest.sort(byAt), count: e.count - (foldStopped ? foldIds.size : 0) };
    })
    .filter((x) => (!filtering ? true : x.live.length + x.rest.length > 0 || (match && status === 'all' && !by && (listSearch ? matchesProject(x.p) : x.p.name.toLowerCase().includes(query.trim().toLowerCase())))));
  const topKeys = new Set([...projects].sort((a, b) => Math.max(b.used, b.convAt) - Math.max(a.used, a.convAt)).slice(0, 3).map((x) => x.key));
  const attnAll = progress.rows.filter((i) => progress.alerts.has(i.id) && byOk(i) && (!match || match(i)));
  const attn = listSearch || status === 'attn' ? [] : attnAll.filter((i) => Boolean(sshHostOf(i)) === ssh);
  // 另一个标签下有等你处理的：标签上亮个点
  const otherAttn = attnAll.some((i) => Boolean(sshHostOf(i)) !== ssh);
  // 每台电脑的会话个数与待处理数（设备范围切换器里显示）
  const counts = {};
  const attnCounts = progress.counts;
  for (const p of s.sessionGroups) counts[p.device] = (counts[p.device] ?? 0) + p.items.length;
  const allOpen = projects.some((x) => isOpen(x));
  const foldAll = () =>
    setFoldState(() => {
      const next = Object.fromEntries(groups.map((g) => [g.key, !allOpen]));
      writeStore(localStorage, FOLD_KEY, next);
      return next;
    });
  // 一个项目：在运行的全列，其余（停了的终端、以前的对话）列最近几个，再多的去项目页
  const renderProject = (x, showDevice, host = null) => {
    const { p } = x;
    const drafting = isDraftProject(p, ui.draftAt);
    const open = drafting || (filtering ? (filterFold[x.key] ?? true) : isOpen(x));
    const toggle = () => (filtering ? setFilterFold((f) => ({ ...f, [x.key]: !open })) : setFold(x.key, !open));
    const { shown, hidden, canCollapse, history } = sidebarEntries([...x.live, ...x.rest], {
      limit: SIDE_SHOW, currentId, expanded: expand[x.key], filtering,
    });
    const convOpen = Boolean(expandConv[x.key]);
    const shownConv = showAllConv[x.key] ? history : history.slice(0, SIDE_SHOW);
    // 未载入的记录在项目页查看，无需先展开不相关的历史对话。
    const more = !filtering && x.count > shown.length + hidden + history.length;
    // 合并的项目：每行标上是哪台电脑的
    const row = (r) => r.kind === 'inst'
      ? <SessionRow key={r.key} inst={r.inst} current={r.inst.id === currentId} />
      : <ConvSideRow key={JSON.stringify([r.m.key, r.key])} p={r.m} conv={r.conv} />;
    return (
      <section key={x.key} className="sproject" aria-label={p.name}>
        <ProjectRow p={p} x={x} open={open} onToggle={toggle} showDevice={showDevice} host={host} />
        {open && p.offline && (
          <p className="slist-note">
            {Date.now() - (p.seenAt ?? 0) > 60000 && p.seenAt ? t('sess.offline_note_at', { count: p.count ?? 0, when: shortAgo(t, p.seenAt) }) : t('sess.offline_note', { count: p.count ?? 0 })}
          </p>
        )}
        {drafting && <DraftSideRow />}
        {open && shown.map(row)}
        {open && (hidden > 0 || canCollapse) && (
          <button type="button" className={canCollapse ? 'slist-more slist-less' : 'slist-more'} aria-expanded={canCollapse}
            onClick={() => setExpand((e) => ({ ...e, [x.key]: !canCollapse }))}>
            {canCollapse ? t('sess.side_less') : t('sess.side_more', { count: hidden })}
          </button>
        )}
        {open && history.length > 0 && (
          <button
            type="button"
            className="slist-hist-sep"
            aria-expanded={convOpen}
            onClick={() => setExpandConv((e) => ({ ...e, [x.key]: !convOpen }))}
          >
            <History size={12} aria-hidden="true" />
            <span>{t('sess.cold_history')}</span>
            <ChevronDown size={12} className="prow-chev" aria-hidden="true" />
          </button>
        )}
        {open && convOpen && shownConv.map(row)}
        {open && convOpen && history.length > SIDE_SHOW && (
          <button type="button" className="slist-more" aria-expanded={Boolean(showAllConv[x.key])} onClick={() => setShowAllConv((e) => ({ ...e, [x.key]: !e[x.key] }))}>
            {showAllConv[x.key] ? t('sess.side_less') : t('sess.side_more', { count: history.length - shownConv.length })}
          </button>
        )}
        {open && more && !p.offline && (
          <Link to={projectPath(p)} className="slist-more">
            {t('sess.all_in_project', { count: x.count })}
          </Link>
        )}
      </section>
    );
  };
  // SSH 标签：保存的主机按 SSH 主机页的顺序，连着的会话列在主机下面；没开窗口的主机点一下就连。
  // 主机删了、那台电脑离线了的，会话照样按主机分组列在后面
  const sshRows = [];
  if (ssh) {
    const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const used = new Set();
    for (const h of sshHosts.hosts.filter((h) => devOk(h.device))) {
      const x = projects.find((y) => (y.p.device ?? null) === (h.device ?? null) && y.p.ssh?.id === h.id);
      if (x) used.add(x.key);
      const hay = `${h.name} ${sshAddr(h)}`.toLowerCase();
      if (filtering && !x && !(match && status === 'all' && words.every((w) => hay.includes(w)))) continue;
      sshRows.push({ h, x: x ?? sshHostEntry(h) });
    }
    for (const x of projects) if (!used.has(x.key)) sshRows.push({ h: null, x });
  }
  const showDev = multi && !scopedSingle;
  const constrained = status !== 'all' || !!by || (multi && (scopedSingle || onlineOnly));
  const clearSearch = () => {
    setQuery('');
    searchRef.current?.focus();
  };
  const localFilters = status !== 'all' || !!by;
  const clearFilters = () => {
    // Keep the query and the selected computer when relaxing status or owner.
    const reset = visibleFilterReset({ status, by, multi: multi && !localFilters, picked, devFilter: picked, onlineOnly });
    if ('status' in reset) setStatus(reset.status);
    if ('by' in reset) setBy(reset.by);
    if ('devFilter' in reset) devices.setScope('all');
    if ('onlineOnly' in reset) setOnline(reset.onlineOnly);
  };
  const searching = !!query.trim();
  const emptyTitle = searching ? t('sess.find.noResults')
    : status === 'attn' ? t('sess.find.noAttention')
    : status === 'running' ? t('sess.find.noRunning')
    : t('sess.find.filtered');
  const EmptyIcon = searching ? Search : status === 'attn' ? Check : SlidersHorizontal;
  const emptyState = !s.error && (
    <div className="sdisc-empty">
      <EmptyIcon size={22} aria-hidden="true" />
      <strong role="status">{emptyTitle}</strong>
      <div className="sdisc-actions">
        {constrained && <button className="btn btn-sm" type="button" onClick={clearFilters}>
          {t(localFilters ? 'sess.find.relax' : 'sess.find.allDevices')}
        </button>}
        {searching && <button className="btn btn-sm" type="button" onClick={clearSearch}>{t('sess.find.clear')}</button>}
        {listSearch && <button className="btn btn-plain btn-sm" type="button" onClick={() => setArchives(true)}>
          <Archive size={14} aria-hidden="true" />{t('archived.title')}
        </button>}
      </div>
    </div>
  );
  const showFocus = !archives && !s.loading && !s.error && access.account.allowed;
  const inScope = inst => ui.readAllowed(inst) && (!s.offline(inst.id) || s.checkingSource(inst.id));
  const available = (inst) => inScope(inst) && s.isFresh(inst.id);
  const focus = showFocus ? focusSessions(globalProgress.rows, {
    available: inScope,
    stateOf: focusState, atOf: i => focusTime(i) || inputAt(i) || startedAt(i),
    recentIds: ui.visitMarkers, recentKeyOf: i => i.id === currentId ? null : ui.visitKey(i),
  }) : null;
  const cached = showFocus ? focusSessions(s.items, {
    available: i => inScope(i) && !s.isFresh(i.id),
    stateOf: focusState, atOf: inputAt, recentIds: ui.visitMarkers, recentKeyOf: i => i.id === currentId ? null : ui.visitKey(i),
  }) : null;
  // 只核对当前范围内目录和实例推送不一致的电脑。
  const refresh = !ssh && access.account.allowed ? mine.filter(needsInstanceRefresh).map(p => p.device) : [];
  useInstanceWarmup(s, showFocus || refresh.length > 0, [...refresh, ...focusWarmSources(cached, s.focusSource)]);
  const hasFocus = !!focus && !!(focus.recent || focus.review.length || focus.working.length || focus.later.length || focus.read.length);
  const offlineDevices = multi ? devices.items.filter(d => !d.online && !d.shared && d.access_mode !== 'shared') : [];
  const openFocus = (id, version) => {
    const row = s.byId(id);
    const inst = row && (!version || row.focus?.id === version ? row : priorResults(row, true).find(i => i.focus.id === version));
    if (!showFocus || !inst || inst.archived_at || !available(inst)) return;
    setReviewOpen(null);
    if (hasStoppedResult(inst) || inst.focus?.index != null || (inst.focus?.seen && !inst.running)) ui.previewResult(inst);
    else ui.openSession(id);
  };
  const focusContext = (i) => {
    const d = multi && devices.byId(s.ownerOf(i.id));
    return [i.quick_chat ? t('draft.quick') : s.projectOf?.(s.byId(i.id))?.name || baseName(sessionDir(i)), d && deviceName(t, d)].filter(Boolean).join(' · ');
  };
  const activeSearch = !s.loading && listSearch;
  const scopeKey = JSON.stringify([indexedQuery?.phrase, status, by, picked, onlineOnly]);
  let body;
  let hasResults = ssh ? sshRows.length > 0 : projects.length > 0;
  if (s.loading || (ssh && !sshHosts.loaded && sshRows.length === 0)) {
    body = <div className="slist-loading"><Spinner size={16} /></div>;
  } else if (listSearch) {
    const rows = orderMatches(projects.flatMap((x) => [...x.live, ...x.rest]
      .filter((r) => !r.m.offline || r.kind === 'conv')
      .map((r) => ({ ...r, x, rank: rank(r, r.m) }))));
    const projectHits = !by && status === 'all' ? mine.filter(p => !p.unlisted && matchesProject(p)) : [];
    body = <SessionSearchResults key={scopeKey} listRef={resultsRef} searchRef={searchRef} rows={rows} projects={projectHits}
      currentId={currentId} emptyState={emptyState} />;
  } else if (ssh) {
    body = (
      <>
        {sshRows.map((r) => renderProject(r.x, showDev, r.h))}
        {sshRows.length === 0 && !filtering && !constrained && !s.error && (
          <div className="slist-empty">
            <p className="slist-note">{t('sess.ssh_empty')}</p>
            <button type="button" className="btn btn-sm slist-add" onClick={() => navigate('/ssh?add=1')}>
              <Plus size={15} aria-hidden="true" />
              {t('ssh.add')}
            </button>
          </div>
        )}
        {sshRows.length > 0 && !filtering && (
          <Link to="/ssh" className="slist-more">
            {t('sess.ssh_manage')}
          </Link>
        )}
      </>
    );
  } else if (groupBy === 'recent') {
    // 最近：不分项目，按你最近一次输入排，没有输入时间的对话用最后写入的时间。
    // 每行下面小字标出项目（颜色点 + 名字）；在运行、等你处理看右边的状态点，等你处理的另外在上面列出来
    // 只有未绑定到现有会话的历史记录才受每个项目的历史条数限制。
    const convCap = (rs) => {
      const n = new Map();
      return rs.filter((r) => {
        if (filtering || !isUnboundHistory(r)) return true;
        const count = (n.get(r.m) ?? 0) + 1;
        n.set(r.m, count);
        return count <= RECENT_CONVS;
      });
    };
    const rows = projects.flatMap((x) => [...x.live, ...convCap(x.rest)].map((r) => ({ ...r, x }))).filter((r) => !r.m.offline || r.kind === 'conv');
    hasResults = rows.length > 0;
    rows.sort(byAt);
    const max = filtering ? rows.length : RECENT_SHOW;
    body = (
      <section className="sproject srecent" aria-label={t('sess.view.recent')}>
        {ui.draftAt && <DraftSideRow />}
        {rows.slice(0, max).map((r) =>
          r.kind === 'inst' ? <SessionRow key={r.key} inst={r.inst} current={r.inst.id === currentId} recent={r.x} /> : <ConvSideRow key={JSON.stringify([r.m.key, r.key])} p={r.m} conv={r.conv} recent={r.x} />,
        )}
        {rows.length > max && (
          <button type="button" className="slist-more" onClick={() => navigate('/history')}>
            {t('sess.recent_more', { count: rows.length - max })}
          </button>
        )}
      </section>
    );
  } else if (groupBy === 'device' && multi) {
    body = devices.items
      .filter((d) => devOk(d.id))
      .map((d) => {
        const ps = projects.filter((x) => x.p.device === d.id);
        const key = `dev:${d.id}`;
        const open = fold[key] ?? true;
        const group = s.groups?.[d.id];
        if (filtering && ps.length === 0) return null;
        return (
          <section key={d.id} className="sdevice">
            <DeviceHead device={d} count={ps.reduce((n, x) => n + x.items.length, 0)} open={open} onToggle={() => setFold(key, !open)} />
            {open && group?.error && <ErrorNote error={group.error} />}
            {open && ps.map((x) => renderProject(x, false))}
            {open && d.online && ps.length === 0 && <p className="slist-note">{t('devices.no_terminals')}</p>}
          </section>
        );
      });
  } else {
    // 项目多了：一个月没用过的（没置顶、没在运行、没有要处理的）收进最后一组
    const monthAgo = Date.now() - MONTH;
    const isOld = (x) => !x.pinned && !x.active && Math.max(x.used, x.convAt) < monthAgo && !x.items.some((i) => i.id === currentId || sessionState(i) === 'attn');
    const old = !filtering && projects.length > OLD_MIN ? projects.filter(isOld) : [];
    const oldOpen = fold.old ?? false;
    const showDevice = showDev;
    body = (
      <>
        {projects.filter((x) => !old.includes(x)).map((x) => renderProject(x, showDevice))}
        {old.length > 0 && (
          <button type="button" className="slist-old" onClick={() => setFold('old', !oldOpen)} aria-expanded={oldOpen}>
            <ChevronDown size={14} className="prow-chev" aria-hidden="true" />
            {t('sess.old_projects', { count: old.length })}
          </button>
        )}
        {oldOpen && old.map((x) => renderProject(x, showDevice))}
      </>
    );
  }
  const viewMenu = ssh
    ? [
        projects.length > 0 && { icon: allOpen ? ChevronsDownUp : ChevronsUpDown, label: t(allOpen ? 'sess.fold_all' : 'sess.unfold_all'), onClick: foldAll },
        { icon: Plus, label: t('ssh.add'), onClick: () => navigate('/ssh?add=1') },
        { icon: Server, label: t('ssh.manage'), onClick: () => navigate('/ssh') },
        'sep',
        { icon: Eraser, label: t('idle.menu'), onClick: () => setCleanup(true) },
      ]
    : [
    hasFocus && { icon: History, label: t('sess.focus.review'), onClick: () => setReviewOpen('menu') },
    defaultView && foldable.size > 0 && { icon: foldStopped ? ChevronDown : EyeOff,
      label: t(foldStopped ? 'sess.listActions.expand' : 'sess.listActions.fold', { n: foldable.size }), onClick: () => setFoldStopped(x => !x) },
    groupBy !== 'recent' && projects.length > 0 && { icon: allOpen ? ChevronsDownUp : ChevronsUpDown, label: t(allOpen ? 'sess.fold_all' : 'sess.unfold_all'), onClick: foldAll },
    { icon: FolderPlus, label: t('sess.add_project'), onClick: () => ui.addProject() },
    { icon: History, label: t('hist.title'), onClick: () => navigate('/history') },
    'sep',
    { icon: Eraser, label: t('idle.menu'), onClick: () => setCleanup(true) },
  ];
  viewMenu.push({ icon: Archive, label: t('archived.title'), onClick: () => setArchives(true) });
  const searchable = Boolean(query.trim()) || s.items.length > 0 || s.projects.length > 3 || s.projects.some((p) => p.total > 0) || (ssh && sshHosts.hosts.length > 3);
  // 标签之间左右键切换（tablist 的习惯）
  const tabKey = (e) => {
    if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
    e.preventDefault();
    const next = tabs[(tabs.indexOf(tab) + 1) % tabs.length];
    setTab(next);
    e.currentTarget.parentElement?.querySelector(`[data-tab="${next}"]`)?.focus();
  };
  return (
    <div className="slist">
      {archives && <ArchivedSessions onClose={() => setArchives(false)} />}
      {cleanup && <IdleCleanupDialog keep={s.tabs} onClose={() => setCleanup(false)} onDone={() => s.reload?.()} />}
      <div className="slist-top">
        <div className="slist-titlebar">
          <div className="slist-tabs grow" role="tablist" aria-label={t('sess.tabs_label')}>
            {tabs.map((k) => (
              <button key={k} type="button" role="tab" data-tab={k} className="slist-tab" aria-selected={tab === k} tabIndex={tab === k ? 0 : -1} onClick={() => setTab(k)} onKeyDown={tabKey}>
                {t(`sess.tab.${k}`)}
                {tab !== k && otherAttn && <span className="sdot sdot-attn" role="img" aria-label={t('sess.state.attn')} />}
              </button>
            ))}
          </div>
          {ssh ? (
            <button type="button" className="btn btn-plain btn-icon" onClick={() => navigate('/ssh?add=1')} aria-label={t('ssh.add')} title={t('ssh.add')}>
              <Plus size={16} />
            </button>
          ) : (
            <NewProjectButton />
          )}
          <PopMenu items={viewMenu} className="btn btn-plain btn-icon" icon={SlidersHorizontal} label={t('sess.view_menu')} sheet />
          {/* 电脑上的会话栏：收起（收起后点图标栏的“会话”展开） */}
          {onCollapse && (
            <button type="button" className="btn btn-plain btn-icon" onClick={onCollapse} aria-label={t('sess.collapse_side')} title={`${t('sess.collapse_side')} (${keyLabel('mod+shift+S')})`}>
              <PanelLeftClose size={16} />
            </button>
          )}
        </div>
        {(multi || devices.localOnly) && (
          <DeviceScopeSwitcher online={onlineOnly} onOnline={setOnline} counts={counts} attnCounts={attnCounts} />
        )}
        {showFocus && (hasFocus || offlineDevices.length > 0) && (
          <div className="sdisc-overview" role="group" aria-label={t('sess.focus.global_label')}>
            {globalProgress.alerts.size > 0 && <button type="button" data-kind="waiting" onClick={() => setReviewOpen('waiting')}>
              {t('sess.focus.waiting')} <b>{globalProgress.alerts.size}</b>
            </button>}
            {globalProgress.results > 0 && <button type="button" data-kind="results" onClick={() => setReviewOpen('results')}>
              {t('sess.focus.results')} <b>{globalProgress.results}</b>
            </button>}
            <button type="button" onClick={() => setReviewOpen('menu')}>
              {multi ? t('sess.focus.global_label') : t('sess.focus.review')}
              {offlineDevices.length > 0 && <span> · {t('sess.focus.offline', { n: offlineDevices.length })}</span>}
              <ChevronRight size={13} aria-hidden="true" />
            </button>
          </div>
        )}
        {searchable && (
          <div className="slist-search">
            <Search size={15} aria-hidden="true" />
            <input ref={searchRef} type="search" value={query} onChange={(e) => setQuery(e.target.value)} onKeyDown={(e) => {
              if (e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (e.key === 'Escape' && query) { e.preventDefault(); setQuery(''); }
              if (e.key === 'ArrowDown' && activeSearch && !e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
                const first = resultsRef.current?.querySelector('.srow-main:not(:disabled), .sdisc-project');
                if (first) { e.preventDefault(); first.focus(); }
              }
            }} placeholder={t(ssh ? 'sess.search_ssh' : 'sess.search')} aria-label={t(ssh ? 'sess.search_ssh' : 'sess.search')} spellCheck={false} />
            <button type="button" className="slist-kbd" onClick={(e) => { e.preventDefault(); window.dispatchEvent(new Event('ll-quick-switch')); }} title={t('qs.title')}>
              {keyLabel('mod+K')}
            </button>
          </div>
        )}
        {(multi || searchable || s.projects.length > 0 || signing) && (
          <div className="sfilters" role="group" aria-label={t('sess.filters')}>
            {!ssh && s.sessionGroups.length > 0 && <ViewSwitch value={groupBy} onChange={setGroupBy} multi={multi && !scopedSingle} />}
            {(multi || searchable) && <StatusFilter value={status} onChange={setStatus} attnCount={focusCount} />}
            {signing && !ssh && <PersonFilter value={byState} onChange={setBy} people={people} me={me} />}
          </div>
        )}
      </div>
      <div className="slist-body">
        {s.error && <ErrorNote error={s.error} />}
        {defaultView && foldStopped && foldable.size > 0 && <button type="button" className="slist-more" onClick={() => setFoldStopped(false)}>{t('sess.listActions.showFolded', { n: foldable.size })}</button>}
        {reviewOpen && showFocus && <Modal open showClose onClose={() => setReviewOpen(null)} title={t('sess.focus.review')}>
          {multi && <p className="small muted">{t('sess.focus.global_label')}</p>}
          {hasFocus ? <SessionFocusShelf {...focus} contextOf={focusContext} open={openFocus}
            initial={reviewOpen === 'results' ? 'results' : 'waiting'} />
            : <p className="muted">{t('sess.find.noAttention')}</p>}
          {offlineDevices.map(d => <p key={d.id} className="small muted">{deviceName(t, d)} · {t('sess.focus.unverified')}</p>)}
        </Modal>}
        {!listSearch && <SessionTips attn={attn.length > 0} />}
        {!showFocus && attn.length > 0 && (
          <section className="sattn" aria-label={t('sess.attention')}>
            <h3 className="slist-label slist-label-warn">
              <AlertCircle size={13} aria-hidden="true" />
              {t('sess.attention')} · {attn.length}
            </h3>
            {attn.map((i) => <SessionRow key={i.id} inst={i} attn current={i.id === currentId} />)}
          </section>
        )}
        {/* 上面有“需要你处理”时才加小标题分开；平时上面的“项目 / 最近”已经说明了下面是什么 */}
        {!showFocus && attn.length > 0 && projects.length > 0 && (
          <h3 className="slist-label slist-label-head">{t(ssh ? 'ssh.title' : groupBy === 'recent' ? 'sess.recent_head' : groupBy === 'device' && multi ? 'sess.by_device' : 'sess.projects')}</h3>
        )}
        {body}
        {!s.loading && (!ssh || sshHosts.loaded) && !listSearch && (filtering || constrained)
          && !hasResults && !attn.length && emptyState}
        {match && !ssh && (
          <button type="button" className="btn btn-plain slist-hist" onClick={() => navigate(`/history?q=${encodeURIComponent(query.trim())}`)}>
            <History size={14} aria-hidden="true" />
            <span className="ellipsis">{t('hist.search_in', { q: query.trim() })}</span>
          </button>
        )}
        {!s.loading && !s.error && !filtering && !constrained && !ssh && groupBy !== 'recent' && !s.projects.some((p) => !isSshProject(p)) && (
          <div className="slist-empty">
            <p className="slist-note">{t('sess.empty_projects')}</p>
            <button type="button" className="btn btn-sm slist-add" onClick={() => ui.addProject()}>
              <FolderPlus size={15} aria-hidden="true" />
              {t('sess.add_project')}
            </button>
          </div>
        )}
        {/* 列表最后一行很淡的快捷键小提示（只在电脑上） */}
        {!filtering && <KeyHint className="slist-keyhint" ids={['quick', 'new', 'pane', 'help', 'files_page', 'settings', 'side_tab']} />}
      </div>
    </div>
  );
}

/**
 * 会话栏里讲一次的几件事（docs/ONBOARDING_2026-10.md §3.3），一次只出一条：
 * 第一次有人等你处理；开过会话后，关掉网页它也接着跑；有了项目后，项目、会话、以前的对话是什么。
 */
function SessionTips({ attn }) {
  const { t } = useTranslation();
  const s = useSessions();
  const { navigate } = useRouter();
  const [attnTip, attnDone] = useTip('sess.attn', attn, 3);
  const [bgTip, bgDone] = useTip('sess.background', s.items.some(isLive), 2);
  const [conceptTip, conceptDone] = useTip('sess.concepts', s.projects.length > 0, 1);
  if (attnTip) {
    return (
      <TipBar icon={AlertCircle} onDone={attnDone} action={{ label: t('tips.attn.go'), onClick: () => navigate('/tasks') }} className="slist-tip">
        <p>{t('tips.attn.body')}</p>
      </TipBar>
    );
  }
  if (bgTip) {
    return (
      <TipBar icon={Moon} onDone={bgDone} className="slist-tip">
        <p>{t('tips.background.body')}</p>
      </TipBar>
    );
  }
  if (conceptTip) {
    return (
      <TipBar icon={Lightbulb} onDone={conceptDone} className="slist-tip">
        <p>{t('tips.concepts.project')}</p>
        <p>{t('tips.concepts.history')}</p>
      </TipBar>
    );
  }
  return null;
}

function NewProjectButton() {
  const { t } = useTranslation();
  const ui = useSessionUi();
  return (
    <button type="button" className="btn btn-plain btn-icon" onClick={() => ui.addProject()} aria-label={t('sess.add_project')} title={t('sess.add_project_hint')}>
      <FolderPlus size={16} />
    </button>
  );
}

/** 手机首页：会话列表（新会话在底部标签栏中间）。 */
export function SessionHome() {
  return (
    <div className="shome">
      <BackendNote />
      <Onboarding />
      <HomeScreenTip />
      <SessionList home />
    </div>
  );
}

// ---------------- 右边打开的会话 ----------------

/** 电脑上会话页由 CSS 撑满（.console-sess，见 styles.css），不用量高度。 */
const DESK = '(min-width: 900px)';

/**
 * 手机上让元素正好填满窗口剩下的高度（上面的横幅、提示有多高都行）。
 * 电脑上量出来的高度会过时（上面的横幅收起时 body 高度不一定变），输入框离底部留一大块空白，改由 CSS 布局撑满。
 */
function useFillHeight(ref, enabled) {
  const [h, setH] = useState(null);
  useLayoutEffect(() => {
    if (!enabled) return undefined;
    const desk = window.matchMedia(DESK);
    const on = () => {
      const el = ref.current;
      if (!el) return;
      if (desk.matches) {
        setH(null);
        return;
      }
      const top = el.getBoundingClientRect().top + window.scrollY;
      setH(Math.max(320, window.innerHeight - top));
    };
    on();
    const ro = new ResizeObserver(on);
    ro.observe(document.body);
    window.addEventListener('resize', on);
    desk.addEventListener?.('change', on);
    return () => {
      ro.disconnect();
      window.removeEventListener('resize', on);
      desk.removeEventListener?.('change', on);
    };
  }, [enabled]);
  return h;
}

/** 会话顶栏里名字后面的一行小字：电脑（颜色点 + 名字）/ 目录。不超过一行、不太宽，悬停看完整的。 */
function SessionLead({ inst }) {
  const { t } = useTranslation();
  const devices = useDevices();
  if (!inst) return null;
  const dev = devices.multi ? devices.byId(terminalDevice(inst.id)) : null;
  const dir = sessionDir(inst);
  // 还跑在 tmux 上的会话（默认开启 termd 之前建的，设计稿 §4.7）；字段是 termd 版本之后才有的，没有就不标
  const old = inst.termd === false;
  const full = [dev && deviceName(t, dev), inst.container && t('sess.in_container', { name: inst.container.name }), dir, old && t('sess.old_term_hint')].filter(Boolean).join(' · ');
  return (
    <span className="slead" title={full}>
      {dev && (
        <>
          <span className="slead-dot" style={{ background: deviceColor(devices, dev.id) }} aria-hidden="true" />
          <span className="slead-dev ellipsis">{deviceName(t, dev)}</span>
          <span className="slead-sep" aria-hidden="true">/</span>
        </>
      )}
      {inst.container && <Container size={12} aria-hidden="true" />}
      <span className="slead-proj ellipsis">{baseName(dir) || dir}</span>
      {old && <span style={{ flexShrink: 0, opacity: 0.7, marginLeft: 6 }}>{t('sess.old_term')}</span>}
    </span>
  );
}

function SessionMenu({ inst }) {
  const a = useActions(inst);
  return <PopMenu items={a.menu(false)} className="btn btn-plain btn-icon" />;
}

/**
 * 右边的会话：当前的显示，最近打开的几个隐藏着保持连接（切回来不用重新连）。
 * 不在会话页时（例如去了“文件”）整块隐藏，终端也不断开。
 */
export function SessionStage({ activeId }) {
  const s = useSessions();
  const ui = useSessionUi();
  const ref = useRef(null);
  const height = useFillHeight(ref, Boolean(activeId));
  useEffect(() => {
    setFocusedDevice(activeId ? terminalDevice(activeId) ?? null : null);
    return () => setFocusedDevice(null);
  }, [activeId]);
  const ids = activeId && !s.recent.includes(activeId) ? [activeId, ...s.recent] : s.recent;
  useEffect(() => {
    if (!activeId) return;
    s.openTab(activeId);
    s.openRecent(activeId);
    s.markTabSeen(activeId);
  }, [activeId]);
  // 被删掉的会话（见 sessions.jsx 的 gone）：标签跟着关掉
  const missing = s.gone;
  useEffect(() => {
    const gone = [...new Set([...s.recent, ...s.tabs])].filter((id) => id !== activeId && missing(id));
    if (gone.length) s.closeTabs(gone, { record: false });
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 仅在列表或打开标签集合变动时检查，避免每帧重跑
  }, [s.items, s.recent, s.tabs, activeId]);
  if (!ids.length) return null;
  return (
    <div className="sstage" ref={ref} hidden={!activeId} style={height ? { height } : undefined}>
      {ids.map((id) => {
        // 电脑离线时用最后一次看到的：终端不卸载，内容还能看
        const inst = s.known(id);
        return (
          <TermPane
            key={id}
            id={id}
            inst={inst}
            missing={missing(id)}
            offline={s.offline(id)}
            active={id === activeId}
            lead={inst && <SessionIcon inst={inst} size={16} />}
            sub={<SessionLead inst={inst} />}
            named={!opensInPage()}
            menu={inst && <SessionMenu inst={inst} />}
            focusN={s.focusReq.id === id ? s.focusReq.n : 0}
            onNewHere={(dir) => ui.newSession({ device: terminalDevice(id), workdir: dir })}
            onStart={async () => {
              await deviceApi(terminalDevice(id)).post(`/instances/${id}/start`);
              s.reload();
            }}
          />
        );
      })}
    </div>
  );
}

// ---------------- 顶部标签（打开的会话） ----------------

/** 点到外面、按 Esc 时关掉弹出的东西。 */
function useDismiss(ref, open, onClose) {
  useLayer(open, onClose, { history: touchUi });
  useEffect(() => {
    if (!open) return undefined;
    const down = (e) => !ref.current?.contains(e.target) && onClose();
    const key = (e) => e.key === 'Escape' && onClose();
    document.addEventListener('pointerdown', down, true);
    document.addEventListener('keydown', key);
    window.addEventListener('blur', onClose);
    return () => {
      document.removeEventListener('pointerdown', down, true);
      document.removeEventListener('keydown', key);
      window.removeEventListener('blur', onClose);
    };
  }, [open]);
}

// 要你处理的状态：在等你回答 / 出错 / 这一轮失败
const ATTN_STATES = new Set(['attn', 'error', 'failed']);
// 在跑的状态（标签列表里分组用）
const BUSY_STATES = new Set(['working', 'background', 'done']);
// 自动收起只收这些：AI 停下了，没有没看的结果
const CALM_STATES = new Set(['idle', 'stopped', 'paused']);
// 每个标签至少这么宽（px），再窄就把不重要的标签缩成只剩图标
const TAB_MIN = 112;
const TAB_ICON_W = 40;

function TabState({ inst }) {
  if (!inst) return null;
  const state = inst.error && !inst.running ? 'error' : sessionState(inst);
  return state === 'idle' || state === 'stopped' ? null : <StateDot state={state} />;
}

function tabStateName(inst) {
  if (!inst) return 'idle';
  return inst.error && !inst.running ? 'error' : sessionState(inst);
}

/** 你在这个会话里最近一次输入的标记（预览标签据此转正；只和自己比，不怕电脑和浏览器时钟不一致）。 */
function typedMark(inst) {
  if (!inst) return 0;
  return Math.max(Date.parse(inst.input_at || '') || 0, Number(inst.chat?.turn?.started_at) || 0);
}

function tabDeviceInfo(id, devices, status, t, sessions) {
  return resolveTabDevice({
    devices,
    status,
    t,
    terminalDev: terminalDevice(id),
    ownerDev: sessions?.ownerOf?.(id) ?? null,
    cachedDev: knownInstanceDevice(id),
    rtc: rtcMode,
    formatName: deviceName,
  });
}

/** 团队模式下解析会话归属（单人时返回 null，遵循 §10 单人隐藏多人元素）。 */
function tabOwnerInfo(inst, me, t) {
  if (!inst || me.solo) return null;
  const id = sessionOwner(inst);
  const mine = id === me.member?.id;
  const matched = me.members?.find((m) => m.id === id);
  const name = inst.created_by_name || matched?.name || memberName(me, id);
  if (!name) return null;
  return {
    id,
    name,
    avatar: inst.created_by_avatar || matched?.avatar || '',
    mine,
    label: mine ? t('sess.by.me') : name,
  };
}

/**
 * 顶部标签（只在电脑上显示，手机上会话整页打开）。
 * - 新开的插在当前标签右边；在会话栏里单击打开的是预览标签（斜体，下次单击别的就替换它；输入过、双击、拖动就转正，见 tabPrefs.js）。
 * - 固定的标签排最前、只显示图标；放不下时，不是当前的、没有要你处理的标签缩成图标，再放不下才横向滚动。
 * - 点 × 关标签时宽度先不变（鼠标离开标签栏才重新排），连着点不会点错。关掉的进“最近收起”，⌘⇧T 或右边 ▾ 里找回。
 * - 有要你处理的标签被滚到看不见的地方时，那一侧边上显示个数，点一下跳过去。
 * - 中键或 × 关掉（只是收起，终端照常运行）；右键：固定、改名、复制链接、停止、关闭其他 / 右侧 / 全部；双击空白处新建。
 * - Ctrl+Tab / Ctrl+⇧Tab 切换，⌘/Ctrl+1…8 第几个，9 最后一个。
 */
export function SessionTabs({ activeId, isAssistant = false }) {
  const toast = useToast();
  const asst = useAssistantSummary();
  const [peersOf, setPeersOf] = useState(null);
  const undoUi = useRef(null);
  const [lastBatch, setLastBatch] = useState(null);
  const [checkingUndo, setCheckingUndo] = useState(null);
  useEffect(() => () => { undoUi.current = null; }, []);
  const { t } = useTranslation();
  const s = useSessions();
  const ui = useSessionUi();
  const { navigate } = useRouter();
  const devices = useDevices();
  const { status } = useStatus();
  const me = useMe();
  const [prefs] = useTabPrefs();
  const bar = useRef(null);
  const [drag, setDrag] = useState(null);
  const [dragOver, setDragOver] = useState(null);
  const [ctx, setCtx] = useState(null);
  const [all, setAll] = useState(false);
  const [q, setQ] = useState('');
  const [allPick, setAllPick] = useState(0);
  // 点 × 关掉后先把标签宽度冻在这么宽（px），鼠标离开标签栏再放开
  const [frozen, setFrozenState] = useState(0);
  const frozenRef = useRef(0);
  const setFrozen = (w) => {
    frozenRef.current = w;
    setFrozenState(w);
  };
  // 放得下几个完整的（不是固定的）标签；Infinity = 都放得下
  const [fullN, setFullN] = useState(Infinity);
  const [renaming, setRenaming] = useState(null);
  const [edges, setEdges] = useState({ left: [], right: [] });
  const ctxRef = useRef(null);
  const allRef = useRef(null);
  useEffect(() => {
    if (ctx && !s.tabs.includes(ctx.id)) setCtx(null);
  }, [ctx, s.tabs]);
  useDismiss(ctxRef, Boolean(ctx), () => setCtx(null));
  useDismiss(allRef, all, () => setAll(false));
  useEffect(() => {
    if (!all) return;
    allRef.current?.querySelector('.stabs-row.picked')?.scrollIntoView({ block: 'nearest', inline: 'nearest', container: 'nearest' });
  }, [allPick, all]);
  const pinned = s.pinnedTabs;
  const previewId = prefs.preview ? s.previewTab?.id ?? null : null;
  const stateOf = (id) => tabStateName(s.known(id));
  const attnIds = s.tabs.filter((id) => ATTN_STATES.has(stateOf(id)));
  const order = s.tabs.join(',');
  useEffect(() => {
    setAllPick(0);
  }, [q, all]);
  useEffect(() => {
    bar.current?.querySelector('.stab.on')?.scrollIntoView({ block: 'nearest', inline: 'nearest', container: 'nearest' });
  }, [activeId, isAssistant, s.tabs.length]);
  useEffect(() => {
    const el = bar.current;
    if (!el) return undefined;
    const onWheel = (e) => {
      const delta = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY;
      if (!delta || el.scrollWidth <= el.clientWidth) return;
      e.preventDefault();
      el.scrollLeft += delta;
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => el.removeEventListener('wheel', onWheel);
  }, [s.tabs.length]);
  // 放不放得下：每个（不是固定的）标签至少 TAB_MIN 宽；放不下时算出能留几个完整的（k·TAB_MIN + 其余·TAB_ICON_W ≤ 宽度），
  // 其余缩成图标。冻着宽度时不重算
  const draftOn = !isAssistant && !activeId && Boolean(ui.draftAt);
  const showDraft = draftOn || Boolean(ui.draftTab);
  const openDraft = () => {
    if (draftOn) window.dispatchEvent(new Event('ll-draft-focus'));
    else if (ui.draftTab) ui.newSession(ui.draftTab);
  };
  const closeDraft = () => {
    ui.setDraftTab(null);
    if (!draftOn) return;
    if (s.tabs.length) ui.openSession(s.tabs.at(-1));
    else navigate('/assistant');
  };
  useLayoutEffect(() => {
    const el = bar.current;
    if (!el) return undefined;
    const assistantTab = el.querySelector('.stab-asst');
    const measure = () => {
      if (frozenRef.current) return;
      const pinN = s.tabs.filter((id) => pinned.includes(id)).length;
      const rest = s.tabs.length - pinN + (showDraft ? 1 : 0);
      const w = el.clientWidth - (assistantTab?.offsetWidth ?? 0) - pinN * TAB_ICON_W;
      if (rest === 0 || w / rest >= TAB_MIN) setFullN(Infinity);
      else setFullN(Math.max(0, Math.floor((w - rest * TAB_ICON_W) / (TAB_MIN - TAB_ICON_W))) - (showDraft ? 1 : 0));
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    if (assistantTab) ro.observe(assistantTab);
    return () => ro.disconnect();
  }, [order, pinned.join(','), showDraft, frozen]);
  // 要你处理、但滚到看不见的标签：在哪一侧
  const attnKey = attnIds.join(',');
  useEffect(() => {
    const el = bar.current;
    if (!el) return undefined;
    const calc = () => {
      const box = el.getBoundingClientRect();
      const left = [];
      const right = [];
      for (const id of attnIds) {
        const tab = el.querySelector(`.stab[data-id="${CSS.escape(id)}"]`);
        if (!tab) continue;
        const r = tab.getBoundingClientRect();
        if (r.right <= box.left + 24) left.push(id);
        else if (r.left >= box.right - 24) right.push(id);
      }
      setEdges((prev) => (prev.left.join() === left.join() && prev.right.join() === right.join() ? prev : { left, right }));
    };
    calc();
    el.addEventListener('scroll', calc, { passive: true });
    const ro = new ResizeObserver(calc);
    ro.observe(el);
    return () => {
      el.removeEventListener('scroll', calc);
      ro.disconnect();
    };
  }, [attnKey, order, fullN, frozen]);
  // 拖动、固定换了位置：标签滑过去（FLIP），而不是一下跳过去
  const positions = useRef(new Map());
  const animateNext = useRef(false);
  useLayoutEffect(() => {
    const el = bar.current;
    if (!el) return;
    const reduce = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
    const next = new Map();
    for (const tab of el.querySelectorAll('.stab[data-id]')) {
      const x = tab.offsetLeft;
      const was = positions.current.get(tab.dataset.id);
      next.set(tab.dataset.id, x);
      if (animateNext.current && !reduce && was !== undefined && was !== x && tab.animate) {
        tab.animate([{ transform: `translateX(${was - x}px)` }, { transform: 'none' }], { duration: 180, easing: 'cubic-bezier(0.2, 0, 0, 1)' });
      }
    }
    positions.current = next;
    animateNext.current = false;
  }, [order]);
  // 预览标签：在里面输入过就转正（和打开预览时比，不看绝对时间）
  const pv = previewId ? s.known(previewId) : null;
  const typed = typedMark(pv);
  const typedBase = useRef({ id: null, v: null });
  useEffect(() => {
    if (!previewId || !pv) return;
    if (typedBase.current.id !== previewId || typedBase.current.v === null) {
      typedBase.current = { id: previewId, v: typed };
      return;
    }
    if (typed > typedBase.current.v) s.keepTab(previewId);
  }, [previewId, Boolean(pv), typed]);
  // 自动收起（设置里开，默认关）：多久没看、AI 也停下了的标签收进“最近收起”。固定的、当前的、要你处理的、在跑的不收
  const firstSeen = useRef({});
  const autoRef = useRef(null);
  autoRef.current = () => {
    if (!prefs.autoHours) return;
    const now = Date.now();
    const limit = prefs.autoHours * 3600e3;
    const ids = s.tabs.filter((id) => {
      if (id === activeId || pinned.includes(id)) return false;
      const inst = s.known(id);
      if (!inst || !CALM_STATES.has(tabStateName(inst))) return false;
      firstSeen.current[id] ??= now;
      const seen = s.tabSeenAt(id) || firstSeen.current[id];
      return now - seen > limit;
    });
    if (ids.length) s.closeTabs(ids, { auto: true });
  };
  useEffect(() => {
    if (!prefs.autoHours) return undefined;
    autoRef.current?.();
    const timer = setInterval(() => autoRef.current?.(), 60_000);
    return () => clearInterval(timer);
  }, [prefs.autoHours]);
  // ⌘W / Ctrl+W 关掉当前标签；⌘⇧T / Ctrl+Shift+T 恢复最近关掉的；Ctrl+Tab / Ctrl+⇧Tab 切换；⌘/Ctrl+1…9 跳到第几个
  const closeRef = useRef(null);
  const reopenRef = useRef(null);
  const cycleRef = useRef(null);
  const nthRef = useRef(null);
  useEffect(() => {
    const run = (e) => {
      if (!closeRef.current?.()) return;
      e.preventDefault?.();
    };
    const onKey = (e) => {
      if (e.isComposing) return;
      const mod = IS_MAC ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
      if (isMod(e, 'w')) {
        run(e);
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === 't') {
        if (reopenRef.current?.()) e.preventDefault();
      } else if (e.ctrlKey && !e.metaKey && !e.altKey && e.key === 'Tab') {
        if (cycleRef.current?.(e.shiftKey ? -1 : 1)) e.preventDefault();
      } else if (mod && !e.altKey && !e.shiftKey && /^[1-9]$/.test(e.key)) {
        if (nthRef.current?.(Number(e.key))) e.preventDefault();
      }
    };
    const onMenu = (e) => e.detail === 'close_tab' && run(e);
    window.addEventListener('keydown', onKey);
    window.addEventListener('ll-menu', onMenu);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('ll-menu', onMenu);
    };
  }, []);
  closeRef.current = () => {
    if (!opensInPage() || !activeId || !s.tabs.includes(activeId)) return false;
    close([activeId]);
    return true;
  };
  reopenRef.current = () => {
    if (!opensInPage()) return false;
    const id = s.takeClosed();
    if (!id) return false;
    ui.openSession(id);
    return true;
  };
  const tabCount = s.tabs.length + Number(showDraft);
  const openAt = index => {
    if (showDraft && index === s.tabs.length) openDraft();
    else if (s.tabs[index]) ui.openSession(s.tabs[index]);
    else return false;
    return true;
  };
  cycleRef.current = (step) => {
    if (!opensInPage() || !tabCount) return false;
    const at = draftOn ? s.tabs.length : s.tabs.indexOf(activeId);
    return openAt(at < 0 ? (step > 0 ? 0 : tabCount - 1) : (at + step + tabCount) % tabCount);
  };
  nthRef.current = n => opensInPage() && openAt(n === 9 ? tabCount - 1 : n - 1);
  const verifiedMember = Boolean(status?.account?.allowed && me.member?.id && me.members?.some(m => m.id === me.member.id));
  const mayRead = id => {
    const inst = s.byId(id);
    return verifiedMember && Boolean(inst) && can(me, 'read_session', inst);
  };
  undoUi.current = (receipt, memberId, previousActive, hidden, settle = false) => {
    if (!verifiedMember || me.member.id !== memberId || lastBatch?.receipt !== receipt) return;
    const checks = new Map();
    if (!settle) for (const id of receipt.pending) {
      const target = s.tabCheck(id, receipt);
      if (target.state === 'check') checks.set(id, target.error);
    }
    if (checks.size) {
      if (checkingUndo?.receipt !== receipt) {
        setCheckingUndo({ receipt, memberId, previousActive, hidden, checks });
        s.confirmTabSources([...checks.keys()], receipt);
        toast(t('sess.tab_batch_checking'));
      }
      return;
    }
    setCheckingUndo(null);
    const result = s.restoreTabBatch(receipt, mayRead);
    if (!result) return;
    const { restored, remaining } = result;
    setLastBatch(remaining ? { receipt, memberId, active: previousActive, count: remaining } : null);
    if (!remaining) setAll(false);
    if (remaining) toast(t('sess.tab_batch_retry', { restored: restored.length, count: remaining }));
    else if (restored.length !== hidden) toast(t('sess.tab_batch_status', { count: restored.length }));
    if (previousActive && restored.includes(previousActive) && !activeId && !ui.draftAt && !s.tabs.length) ui.openSession(previousActive);
  };
  // Keep the exact receipt while checks are pending. A fresh error object from
  // the provider means the request settled; transport failures remain retryable.
  useEffect(() => {
    if (!checkingUndo) return;
    const { receipt, memberId, previousActive, hidden, checks } = checkingUndo;
    if (!verifiedMember || memberId !== me.member?.id || lastBatch?.receipt !== receipt) { setCheckingUndo(null); return; }
    for (const [id, oldError] of checks) {
      if (!receipt.pending.has(id)) continue;
      const target = s.tabCheck(id, receipt);
      if (target.state === 'check' && (!target.error || target.error === oldError)) return;
    }
    undoUi.current?.(receipt, memberId, previousActive, hidden, true);
  }, [checkingUndo, s, me, verifiedMember, lastBatch, activeId]);
  useEffect(() => {
    if (!checkingUndo) return undefined;
    const { receipt, memberId, previousActive, hidden } = checkingUndo;
    const timer = setTimeout(() => undoUi.current?.(receipt, memberId, previousActive, hidden, true), 15000);
    return () => clearTimeout(timer);
  }, [checkingUndo]);
  const canUndo = verifiedMember && lastBatch && lastBatch.receipt.pending.size > 0 && lastBatch.memberId === (me.member?.id ?? null);
  const waiting = Boolean(checkingUndo && checkingUndo.receipt === lastBatch?.receipt);
  const undoLabel = t(waiting ? 'sess.tab_batch_checking' : 'sess.tab_undo_last');
  const undoLast = () => canUndo && undoUi.current?.(lastBatch.receipt, lastBatch.memberId, lastBatch.active, lastBatch.count);
  if (!opensInPage()) return null;
  function close(ids, opts) {
    setCtx(null);
    const receipt = s.closeTabs(ids, opts);
    if (receipt && verifiedMember) {
      s.confirmTabSources([...receipt.pending], receipt);
      const hidden = receipt.pending.size, memberId = me.member?.id ?? null;
      setLastBatch({ receipt, memberId, active: activeId, count: hidden });
      toast(t('sess.tab_batch_hidden', { count: hidden }), 'ok', {
        label: t('sess.undo'), onClick: () => undoUi.current?.(receipt, memberId, activeId, hidden),
      });
    }
    if (!activeId || !ids.includes(activeId)) return;
    // 关掉的是当前的：切到右边的，没有就左边的，都没有回开始页
    const at = s.tabs.indexOf(activeId);
    const keep = (x) => !ids.includes(x);
    const next = s.tabs.slice(at + 1).find(keep) ?? s.tabs.slice(0, at).reverse().find(keep);
    if (next) ui.openSession(next);
    else navigate('/');
  }
  // 鼠标点 × / 中键关：先冻住宽度，下一个标签的 × 正好挪到鼠标底下
  const closeByMouse = (id, el) => {
    const tab = el?.closest?.('.stab');
    if (tab && !tab.dataset.pinned && !tab.dataset.compact) setFrozen(tab.getBoundingClientRect().width);
    close([id]);
  };
  const reopen = (id) => {
    setAll(false);
    if (s.takeClosed(id)) ui.openSession(id);
  };
  const move = (id, to) => {
    animateNext.current = true;
    s.keepTab(id);
    s.moveTab(id, to);
  };
  const pin = (id, on) => {
    animateNext.current = true;
    setCtx(null);
    s.pinTab(id, on);
  };
  const tip = (inst) => {
    if (!inst) return '';
    const { name: devName } = tabDeviceInfo(inst.id, devices, status, t, s);
    const owner = tabOwnerInfo(inst, me, t);
    return [
      sessionTitle(inst),
      customName(inst) && t('sess.my_name', { name: customName(inst) }),
      owner && t('sess.by.opened_by', { name: owner.name }),
      [devName, inst.container?.name, sessionDir(inst)].filter(Boolean).join(' · '),
      inst.id === previewId && t('sess.tab_preview_hint'),
    ]
      .filter(Boolean)
      .join('\n');
  };
  const words = q.trim().toLowerCase();
  const matches = (id) => {
    if (!words) return true;
    const i = s.known(id);
    if (!i) return false;
    const { name: devName } = tabDeviceInfo(id, devices, status, t, s);
    const owner = tabOwnerInfo(i, me, t);
    return [sessionTitle(i), i?.name, owner?.name, owner?.label, devName, sessionDir(i), i?.container?.name, i?.launch].filter(Boolean).join(' ').toLowerCase().includes(words);
  };
  // ▾ 列表：要你处理的 → 在跑的 → 其他（组内按标签顺序），最后是最近收起的
  const projectFor = id => {
    const inst = s.byId(id);
    if (!inst || !s.tabReady(id) || !mayRead(id)) return null;
    const project = s.projectOf(inst);
    return project?.workdir ? project : null;
  };
  const peerProject = all && peersOf && s.tabs.includes(peersOf.id) ? projectFor(peersOf.id) : null;
  const scopedProject = peerProject?.key === peersOf?.key ? peerProject : null;
  const peerHeading = scopedProject ? t('sess.tab_peer_heading', { name: scopedProject.name }) : t('sess.tab_peer_switch');
  const peerIds = scopedProject ? siblingTabs(peersOf.id, s.tabs, projectFor) : [];
  const openListed = (peersOf ? peerIds : s.tabs).filter(matches);
  const groups = [
    ['attn', openListed.filter((id) => ATTN_STATES.has(stateOf(id)))],
    ['busy', openListed.filter((id) => BUSY_STATES.has(stateOf(id)))],
    ['other', openListed.filter((id) => !ATTN_STATES.has(stateOf(id)) && !BUSY_STATES.has(stateOf(id)))],
  ].filter(([, ids]) => ids.length);
  const closedListed = peersOf ? [] : s.closedTabs.filter((x) => s.known(x.id) && matches(x.id)).slice(0, 10);
  const listDraft = !peersOf && showDraft && t('sess.new').toLowerCase().includes(words);
  const flat = [...groups.flatMap(([, ids]) => ids.map((id) => ({ id }))), ...(listDraft ? [{ draft: true }] : []), ...closedListed.map((x) => ({ id: x.id, closed: true }))];
  const pickRow = (row) => {
    if (!row) return;
    if (row.closed) return reopen(row.id);
    setAll(false);
    if (row.draft) return openDraft();
    ui.openSession(row.id);
  };
  const { devId: draftDevId, name: draftDevName } = resolveTabDevice({
    devices,
    status,
    t,
    terminalDev: devices.multi ? (ui.draftAt ?? ui.draftTab)?.device ?? null : null,
    rtc: rtcMode,
    formatName: deviceName,
  });
  const onTabListKeyDown = (e) => {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return;
    const btns = Array.from(bar.current?.querySelectorAll('[role="tab"]') ?? []);
    if (btns.length < 2) return;
    const i = btns.indexOf(document.activeElement);
    if (i < 0) return;
    e.preventDefault();
    const next = e.key === 'Home' ? 0 : e.key === 'End' ? btns.length - 1 : (i + (e.key === 'ArrowRight' ? 1 : -1) + btns.length) % btns.length;
    btns[next]?.focus();
  };
  const showMeta = devices.multi || !me.solo;
  const openCtx = (id, x, y) => {
    if (mayRead(id)) s.confirmTabSources([id]);
    setAll(false);
    setCtx({ id, x, y, opened: [...s.tabs] });
  };
  // 拖到两边自动滚；拖到空白处放下 = 放到最后
  const onTrackDragOver = (e) => {
    if (!drag) return;
    e.preventDefault();
    const el = bar.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    const edge = 48;
    if (e.clientX < r.left + edge) el.scrollLeft -= Math.ceil((r.left + edge - e.clientX) / 4);
    else if (e.clientX > r.right - edge) el.scrollLeft += Math.ceil((e.clientX - (r.right - edge)) / 4);
    if (!e.target.closest?.('.stab')) setDragOver(null);
  };
  const onTrackDrop = (e) => {
    if (!drag || e.target.closest?.('.stab')) return;
    e.preventDefault();
    move(drag, s.tabs.length - 1);
    setDragOver(null);
  };
  const jumpEdge = (ids) => {
    const id = ids[0];
    if (id) ui.openSession(id);
  };
  // 留完整的：当前、预览、要你处理的先留，再按最近看过的
  const fullSet = (() => {
    if (fullN === Infinity) return null;
    const cand = s.tabs.filter((id) => !pinned.includes(id));
    const must = cand.filter((id) => id === activeId || id === previewId || ATTN_STATES.has(stateOf(id)));
    const others = cand.filter((id) => !must.includes(id)).sort((a, b) => s.tabSeenAt(b) - s.tabSeenAt(a));
    return new Set([...must, ...others.slice(0, Math.max(0, fullN - must.length))]);
  })();
  const targets = ctx && tabMenuTargets(ctx.opened, s.tabs, ctx.id, pinned, activeId, (id) => {
    const inst = s.items.find((item) => item.id === id);
    return inst?.running === false && !s.offline(id) && tabStateName(inst) === 'stopped';
  });
  const focusCtxTab = () => {
    const el = bar.current?.querySelector(`.stab[data-id="${CSS.escape(ctx.id)}"] [role="tab"]`);
    el?.focus({ preventScroll: true });
  };
  const ctxProject = ctx && projectFor(ctx.id);
  const ctxPeers = ctxProject ? siblingTabs(ctx.id, s.tabs, projectFor) : [];
  const closeFromMenu = (ids, reversible = false) => {
    focusCtxTab();
    close(ids, { reversible });
    // A removed opener can leave focus on <body>. Never steal it from a dialog or editor.
    if (ids.includes(ctx.id)) requestAnimationFrame(() => {
      if (document.activeElement !== document.body) return;
      const next = bar.current?.querySelector('.stab.on [role="tab"], [role="tab"][aria-selected="true"]') ||
        bar.current?.querySelector('[role="tab"]');
      next?.focus({ preventScroll: true });
    });
  };
  const unpinned = (ids) => ids.filter((x) => !pinned.includes(x));
  return (
    <div
      className="stabs"
      data-compact={showMeta ? undefined : ''}
      data-frozen={frozen ? '' : undefined}
      style={frozen ? { '--stab-w': `${frozen}px` } : undefined}
      onMouseLeave={() => frozenRef.current && setFrozen(0)}
    >
      {!s.tabs.length && canUndo && <button type="button" className="btn btn-plain btn-sm" onClick={undoLast} disabled={waiting}><RotateCcw size={14} aria-hidden="true" />{undoLabel}</button>}
      <div className="stabs-track">
        <div
          className="stabs-scroll"
          ref={bar}
          role="tablist"
          aria-label={t('sess.tabs')}
          focusgroup="tablist nomemory"
          onKeyDown={onTabListKeyDown}
          onDragOver={onTrackDragOver}
          onDrop={onTrackDrop}
          onDoubleClick={(e) => !e.target.closest?.('.stab') && ui.newSession()}
        >
          <div className={`stab stab-asst ${isAssistant ? 'on' : ''} ${asst.waiting > 0 ? 'attn' : ''}`} data-pinned="">
            <button
              type="button"
              className="stab-main"
              role="tab"
              aria-selected={isAssistant}
              onClick={() => navigate('/assistant')}
              title={`${t('asst.title')} (${keyLabel('mod+shift+A')})`}
            >
              <span className="stab-asst-ico">
                <Sparkles size={14} aria-hidden="true" />
                {(asst.thinking || asst.working > 0) && <span className="stab-asst-live" aria-hidden="true" />}
              </span>
              <span className="stab-title">{t('asst.title')}</span>
              {asst.waiting > 0 && <span className="stab-asst-badge">{asst.waiting}</span>}
            </button>
          </div>
          {s.tabs.map((id, k) => {
            const isPinned = pinned.includes(id);
            const active = id === activeId;
            return (
              <SessionTab
                key={id}
                id={id}
                index={k}
                active={active}
                pinned={isPinned}
                preview={id === previewId}
                compact={Boolean(fullSet) && !isPinned && !fullSet.has(id)}
                showMeta={showMeta}
                title={tip(s.known(id))}
                dragging={drag === id}
                dropSide={dragOver?.index === k && drag !== id ? dragOver.side : null}
                onDragStart={() => setDrag(id)}
                onDragOver={(side) => setDragOver({ index: k, side })}
                onDragEnd={() => {
                  setDrag(null);
                  setDragOver(null);
                }}
                onDrop={(to) => {
                  if (drag && drag !== id) {
                    const from = s.tabs.indexOf(drag);
                    const side = dragOver?.index === to ? dragOver.side : 'left';
                    const rawTo = side === 'right' ? to + 1 : to;
                    const target = from >= 0 && from < rawTo ? rawTo - 1 : rawTo;
                    move(drag, target);
                  }
                  setDragOver(null);
                }}
                onClose={(el) => closeByMouse(id, el)}
                menuOpen={ctx?.id === id}
                onMenu={(x, y) => openCtx(id, x, y)}
                onRename={() => setRenaming(id)}
              />
            );
          })}
          {showDraft && (
            <div className={`stab stab-draft ${draftOn ? 'on' : ''}`} style={draftDevId ? { '--dc': deviceColor(devices, draftDevId) } : undefined}>
              <button type="button" className="stab-main" role="tab" aria-selected={draftOn} onClick={openDraft} focusgroupstart={draftOn ? '' : undefined}>
                <span className="stab-body">
                  <span className="stab-row1">
                    <span className="draft-tile" aria-hidden="true" />
                    <span className="stab-title ellipsis">{t('sess.new')}</span>
                  </span>
                  {showMeta && (
                    <span className="stab-meta">
                      {!me.solo && me.member && (
                        <>
                          <span className="stab-owner mine ellipsis">
                            <Avatar member={me.member} size={12} />
                            <span className="ellipsis">{t('sess.by.me')}</span>
                          </span>
                          {draftDevName && <span className="stab-sep" aria-hidden="true">·</span>}
                        </>
                      )}
                      {draftDevName && (
                        <span className="stab-dev ellipsis">
                          <span className="stab-dev-dot" aria-hidden="true" />
                          <span className="ellipsis">{draftDevName}</span>
                        </span>
                      )}
                    </span>
                  )}
                </span>
              </button>
              <button type="button" className="stab-x" onClick={closeDraft} aria-label={t('draft.close')} title={t('draft.close')}>
                <X size={13} />
              </button>
            </div>
          )}
        </div>
        {edges.left.length > 0 && (
          <button type="button" className="stabs-edge" data-side="left" onClick={() => jumpEdge(edges.left.slice().reverse())} title={t('sess.tabs_attn_hidden', { count: edges.left.length })}>
            <ChevronLeft size={13} aria-hidden="true" />
            <span className="stabs-edge-dot" aria-hidden="true" />
            {edges.left.length}
          </button>
        )}
        {edges.right.length > 0 && (
          <button type="button" className="stabs-edge" data-side="right" onClick={() => jumpEdge(edges.right)} title={t('sess.tabs_attn_hidden', { count: edges.right.length })}>
            <span className="stabs-edge-dot" aria-hidden="true" />
            {edges.right.length}
            <ChevronRight size={13} aria-hidden="true" />
          </button>
        )}
      </div>
      <button type="button" className="btn btn-plain btn-icon stabs-new" onClick={() => ui.newSession()} aria-label={t('sess.tab_new')} title={t('sess.tab_new_hint')}>
        <Plus size={16} />
      </button>
      <div className="stabs-all-wrap" ref={allRef}>
        <button type="button" className="btn btn-plain btn-icon stabs-more" onClick={() => { setPeersOf(null); setQ(''); setAll(!all); }} aria-expanded={all} aria-label={t('sess.tabs_all')} title={t('sess.tabs_all')}>
          <ChevronDown size={15} />
          <span className="stabs-count">{tabCount}</span>
          {attnIds.length > 0 && <span className="stabs-alert-dot" aria-hidden="true" />}
        </button>
        {all && (
          <div className="stabs-all" role="dialog" aria-label={peersOf ? peerHeading : t('sess.tabs_all')}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing || e.key !== 'Escape') return;
              e.preventDefault(); e.stopPropagation(); setAll(false);
              const origin = peersOf && bar.current?.querySelector(`.stab[data-id="${CSS.escape(peersOf.id)}"] [role="tab"]`);
              (origin || allRef.current?.querySelector('.stabs-more'))?.focus({ preventScroll: true });
            }}>
            {peersOf && <div className="tab-peer-scope"><span title={scopedProject?.name}>{peerHeading}</span>
              <button type="button" className="btn btn-plain btn-sm" onClick={() => {
                setPeersOf(null); setQ(''); setAllPick(0); allRef.current?.querySelector('input')?.focus();
              }}>{t('sess.tabs_all')}</button></div>}
            <label className="slist-search">
              <Search size={14} aria-hidden="true" />
              <input
                type="search"
                value={q}
                onChange={(e) => setQ(e.target.value)}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing || !flat.length) return;
                  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                    e.preventDefault();
                    setAllPick((p) => (p + (e.key === 'ArrowDown' ? 1 : -1) + flat.length) % flat.length);
                  } else if (e.key === 'Enter') {
                    e.preventDefault();
                    pickRow(flat[allPick] ?? flat[0]);
                  }
                }}
                placeholder={t('sess.tabs_search')}
                aria-label={t('sess.tabs_search')}
                spellCheck={false}
                autoFocus={!isTouch()}
              />
            </label>
            <div className={peersOf ? "stabs-list tab-peer-list" : "stabs-list"}>
              {groups.map(([key, ids]) => (
                <div key={key} className="stabs-group" role="group" aria-label={t(`sess.tabs_group_${key}`)}>
                  {groups.length > 1 && <div className="stabs-group-head">{t(`sess.tabs_group_${key}`)}</div>}
                  {ids.map((id) => {
                    const idx = flat.findIndex((r) => !r.closed && r.id === id);
                    return (
                      <TabListRow
                        key={id}
                        id={id}
                        active={id === activeId}
                        picked={idx === allPick}
                        pinned={pinned.includes(id)}
                        title={tip(s.known(id))}
                        onHover={() => setAllPick(idx)}
                        onOpen={() => pickRow({ id })}
                        onMenu={openCtx}
                        onClose={() => close([id])}
                      />
                    );
                  })}
                </div>
              ))}
              {listDraft && (
                <div className={`stabs-row ${draftOn ? 'on' : ''} ${flat[allPick]?.draft ? 'picked' : ''}`} onMouseEnter={() => setAllPick(openListed.length)}>
                  <button type="button" className="stabs-row-main" onClick={() => pickRow({ draft: true })}>
                    <span className="draft-tile" aria-hidden="true" />{t('sess.new')}
                  </button>
                </div>
              )}
              {closedListed.length > 0 && (
                <div className="stabs-group stabs-group-closed" role="group" aria-label={t('sess.tabs_closed')}>
                  <div className="stabs-group-head">{t('sess.tabs_closed')}</div>
                  {closedListed.map((x) => {
                    const idx = flat.findIndex((r) => r.closed && r.id === x.id);
                    return (
                      <TabListRow
                        key={x.id}
                        id={x.id}
                        closed={x}
                        picked={idx === allPick}
                        title={tip(s.known(x.id))}
                        onHover={() => setAllPick(idx)}
                        onOpen={() => reopen(x.id)}
                      />
                    );
                  })}
                </div>
              )}
              {flat.length === 0 && <p className="slist-note">{t('sess.no_match')}</p>}
            </div>
            {!peersOf && canUndo && <button type="button" className="btn btn-plain btn-sm tab-batch-recovery" onClick={undoLast} disabled={waiting}>
              <RotateCcw size={14} aria-hidden="true" />{undoLabel}
            </button>}
            <div className="stabs-all-foot">
              <span className="muted small">{t('sess.tabs_keys', { reopen: keyLabel('mod+shift+T'), cycle: 'Ctrl+Tab', nth: keyLabel('mod+1…9') })}</span>
              {!peersOf && <button type="button" className="btn btn-plain btn-sm stabs-close-all" onClick={() => { setAll(false); close(unpinned(s.tabs), { reversible: true }); }} disabled={unpinned(s.tabs).length === 0}>
                {t('sess.tabs_close_all')}
              </button>}
            </div>
          </div>
        )}
      </div>
      {renaming && s.known(renaming) && <RunRename key={renaming} inst={s.known(renaming)} onDone={() => setRenaming(null)} />}
      {ctx && s.tabs.includes(ctx.id) && (
        <TabCtxMenu
          key={ctx.id}
          menuRef={ctxRef}
          ctx={ctx}
          pinned={pinned.includes(ctx.id)}
          preview={ctx.id === previewId}
          onPin={(on) => { focusCtxTab(); pin(ctx.id, on); }}
          onKeep={() => { focusCtxTab(); setCtx(null); s.keepTab(ctx.id); }}
          onDone={() => { focusCtxTab(); setCtx(null); }}
          onPeers={ctxPeers.length ? () => {
            setCtx(null); setQ(''); setAllPick(0); setPeersOf({ id: ctx.id, key: ctxProject.key }); setAll(true);
          } : null}
          peerCount={ctxPeers.length}
          onClose={closeFromMenu}
          targets={targets}
        />
      )}
    </div>
  );
}

/** One target, even when a background tab was opened from the keyboard. */
function TabCtxMenu({ menuRef, ctx, pinned, preview, onPin, onKeep, onDone, onClose, onPeers, peerCount, targets }) {
  const { t } = useTranslation();
  const s = useSessions();
  const inst = s.known(ctx.id);
  const [pos, setPos] = useState({ left: ctx.x, top: ctx.y });
  useLayoutEffect(() => {
    const node = menuRef.current;
    if (!node) return undefined;
    const place = () => {
      const rect = node.getBoundingClientRect();
      const next = menuPlacement(ctx.x, ctx.y, rect.width, rect.height, window.innerWidth, window.innerHeight);
      setPos((prev) => prev.left === next.left && prev.top === next.top ? prev : next);
    };
    place();
    node.querySelector('button:not(:disabled)')?.focus({ preventScroll: true });
    const observer = new ResizeObserver(place);
    observer.observe(node);
    window.addEventListener('resize', place);
    return () => { observer.disconnect(); window.removeEventListener('resize', place); };
  }, [ctx, menuRef]);
  const menuKey = (event) => {
    if (event.isComposing) return;
    const exit = menuDismissKey(event);
    if (exit) {
      // Tab continues from the opener; Ctrl(+Shift)+Tab must reach SessionTabs' window handler.
      if (exit === 'escape') event.preventDefault();
      if (exit !== 'shortcut') event.stopPropagation();
      onDone();
      return;
    }
    const nodes = [...event.currentTarget.querySelectorAll('button:not(:disabled)')];
    const next = menuKeyIndex(event.key, nodes.indexOf(document.activeElement), nodes.length);
    if (next === null) return;
    event.preventDefault();
    event.stopPropagation();
    nodes[next]?.focus();
  };
  const name = inst ? sessionTitle(inst) : ctx.id;
  const row = (label, ids) => (
    <button type="button" role="menuitem" onClick={() => onClose(ids, true)} disabled={!ids.length}>
      <span className="stabs-ctx-pad" aria-hidden="true" />{label}
      <span className="tab-menu-count">{ids.length}</span>
    </button>
  );
  return (
    <div className="pop-menu stabs-ctx session-tab-menu" ref={menuRef} role="menu"
      aria-label={t('sess.tab_menu_for', { name })} onKeyDown={menuKey} style={pos}>
      <div className="tab-menu-head" role="presentation">
        <strong title={name}>{name}</strong>
        <small>{t('sess.tab_hide_hint')}</small>
      </div>
      <button type="button" role="menuitem" onClick={() => onPin(!pinned)}>
        {pinned ? <PinOff size={14} aria-hidden="true" /> : <Pin size={14} aria-hidden="true" />}
        {t(pinned ? 'sess.tab_unpin' : 'sess.tab_pin')}
      </button>
      {onPeers && <button type="button" role="menuitem" onClick={onPeers}><Folder size={14} aria-hidden="true" />
        {t('sess.tab_peer_switch')}<span className="tab-menu-count">{peerCount}</span></button>}
      {preview && <button type="button" role="menuitem" onClick={onKeep}><Check size={14} aria-hidden="true" />{t('sess.tab_keep')}</button>}
      <hr role="separator" />
      <button type="button" role="menuitem" onClick={() => onClose([ctx.id])}><X size={14} aria-hidden="true" />{t('sess.tab_hide_this')}</button>
      {targets.stopped.length > 0 && row(t('sess.tab_hide_stopped'), targets.stopped)}
      {row(t('sess.tab_hide_others'), targets.others)}
      {row(t('sess.tab_hide_right'), targets.right)}
      {row(t('sess.tab_hide_unpinned'), targets.all)}
      {inst && <><hr role="separator" /><TabInstItems inst={inst} onDone={onDone} /></>}
    </div>
  );
}

/** 右键菜单里跟会话本身有关的：改名、复制链接、停止。 */
function TabInstItems({ inst, onDone }) {
  const { t } = useTranslation();
  const toast = useToast();
  const a = useActions(inst);
  const copyLink = async () => {
    onDone();
    try {
      await navigator.clipboard.writeText(`${window.location.origin}/s/${inst.id}`);
      toast(t('action.copied'));
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };
  return (
    <>
      {a.rename && (
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onDone();
            a.rename();
          }}
          disabled={a.busy}
        >
          <TextCursorInput size={14} aria-hidden="true" />
          {t('sess.tab_rename')}
        </button>
      )}
      <button type="button" role="menuitem" onClick={copyLink}>
        <Link2 size={14} aria-hidden="true" />
        {t('sess.tab_copy_link')}
      </button>
      {a.write && inst.keep_running != null && (
        <button type="button" role="menuitem" disabled={a.busy} onClick={() => { onDone(); a.toggleKeepRunning(); }}>
          <InfinityIcon size={14} aria-hidden="true" />
          {t(inst.keep_running ? 'idle.unkeep' : 'idle.keep')}
        </button>
      )}
      {a.write && a.live && (
        <button
          className="tab-menu-stop"
          type="button"
          role="menuitem"
          onClick={() => {
            onDone();
            a.stop();
          }}
          disabled={a.busy}
        >
          <Square size={14} aria-hidden="true" />
          {t('sess.tab_stop')}
        </button>
      )}
    </>
  );
}

/** ▾ 列表里的一行（开着的或最近收起的）。 */
function TabListRow({ id, active, picked, pinned, closed, title, onHover, onOpen, onMenu, onClose }) {
  const { t } = useTranslation();
  const s = useSessions();
  const devices = useDevices();
  const { status } = useStatus();
  const me = useMe();
  const inst = s.known(id);
  const owner = tabOwnerInfo(inst, me, t);
  const { name: devName } = tabDeviceInfo(id, devices, status, t, s);
  return (
    <div className={`stabs-row ${active ? 'on' : ''} ${picked ? 'picked' : ''} ${closed ? 'closed' : ''}`} onMouseEnter={onHover}>
      <button type="button" className="stabs-row-main" onClick={onOpen} title={title}>
        <SessionIcon inst={inst} size={15} />
        <span className="stabs-row-text">
          <span className="stabs-row-head">
            <span className="ellipsis">{inst ? sessionTitle(inst) : id}</span>
            {pinned && <Pin size={11} className="stabs-row-pin" aria-label={t('sess.tab_pinned')} />}
            {owner && (
              <span className={`stab-owner ${owner.mine ? 'mine' : 'other'}`}>
                <Avatar member={owner} size={13} />
                <span>{owner.label}</span>
              </span>
            )}
          </span>
          <span className="stabs-row-sub ellipsis">
            {devName && <span className="stabs-row-dev">{devName}</span>}
            {closed ? <span>{t(closed.auto ? 'sess.tabs_closed_auto' : 'sess.tabs_closed_by_you')}</span> : inst && <SessionLead inst={inst} />}
          </span>
        </span>
        <TabState inst={inst} />
      </button>
      {!closed && !isDesktopApp && (
        <button type="button" className="btn btn-plain btn-icon" aria-haspopup="menu"
          aria-label={t('sess.tab_menu_for', { name: inst ? sessionTitle(inst) : id })}
          onClick={(e) => {
            const rect = e.currentTarget.getBoundingClientRect();
            onMenu(id, rect.left, rect.bottom);
          }}>
          <Ellipsis size={16} />
        </button>
      )}
      {closed ? (
        <span className="stabs-row-reopen" aria-hidden="true">
          <RotateCcw size={13} />
        </span>
      ) : (
        <button type="button" className="btn btn-plain btn-icon stab-x" onClick={onClose} aria-label={t('sess.tab_close')} title={t('sess.tab_close')}>
          <X size={14} />
        </button>
      )}
    </div>
  );
}

function SessionTab({ id, index, active, pinned, preview, compact, showMeta, title, dragging, dropSide, onDragStart, onDragOver, onDragEnd, onDrop, onClose, menuOpen, onMenu, onRename }) {
  const { t } = useTranslation();
  const s = useSessions();
  const ui = useSessionUi();
  const devices = useDevices();
  const { status } = useStatus();
  const me = useMe();
  const inst = s.known(id);
  const state = tabStateName(inst);
  const { devId: dev, name: devName } = tabDeviceInfo(id, devices, status, t, s);
  const owner = tabOwnerInfo(inst, me, t);
  // 按下就切换（见 usePressActivate）；要能拖动，所以按下时不拦默认行为，焦点之后交给输入框
  const { onMouseDown: _keep, ...press } = usePressActivate(() => ui.openSession(id), false);
  const iconOnly = pinned || compact;
  return (
    <div
      className={`stab ${active ? 'on' : ''} ${owner && !owner.mine ? 'stab-other' : ''} ${dragging ? 'dragging' : ''}`}
      data-id={id}
      data-state={ATTN_STATES.has(state) ? (state === 'attn' ? 'waiting' : 'error') : undefined}
      data-drop={dropSide || undefined}
      data-pinned={pinned ? '' : undefined}
      data-compact={compact ? '' : undefined}
      data-preview={preview ? '' : undefined}
      style={dev ? { '--dc': deviceColor(devices, dev) } : undefined}
      draggable
      onDragStart={(e) => {
        e.dataTransfer.effectAllowed = 'move';
        e.dataTransfer.setData('text/plain', id);
        onDragStart();
      }}
      onDragEnd={onDragEnd}
      onDragOver={(e) => {
        e.preventDefault();
        const r = e.currentTarget.getBoundingClientRect();
        onDragOver?.(e.clientX < r.left + r.width / 2 ? 'left' : 'right');
      }}
      onDrop={(e) => {
        e.preventDefault();
        e.stopPropagation();
        onDrop(index);
      }}
      onMouseDown={(e) => e.button === 1 && e.preventDefault()}
      onAuxClick={(e) => {
        if (e.button !== 1) return;
        e.preventDefault();
        onClose(e.currentTarget);
      }}
      onContextMenu={(e) => {
        if (!canOpenContextMenu(e)) return;
        e.preventDefault();
        const rect = e.currentTarget.getBoundingClientRect();
        if (!e.clientX && !e.clientY) onMenu(rect.left, rect.bottom);
        else onMenu(e.clientX, e.clientY);
      }}
    >
      <button
        type="button"
        role="tab"
        aria-selected={active}
        focusgroupstart={active ? '' : undefined}
        className="stab-main"
        aria-haspopup="menu"
        aria-expanded={menuOpen}
        {...press}
        onKeyDown={(event) => {
          if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return;
          event.preventDefault();
          event.stopPropagation();
          const rect = event.currentTarget.getBoundingClientRect();
          onMenu(rect.left, rect.bottom);
        }}
        onDoubleClick={() => {
          // 预览标签双击 = 留下来；正式标签双击 = 改名
          if (preview) s.keepTab(id);
          else onRename();
        }}
        title={title}
        aria-label={iconOnly ? (inst ? sessionTitle(inst) : id) : undefined}
      >
        <span className="stab-body">
          <span className="stab-row1">
            <SessionIcon inst={inst} size={13} />
            {!iconOnly && <span className="stab-title ellipsis">{inst ? sessionTitle(inst) : '…'}</span>}
            {!iconOnly && inst?.private && <Lock size={10} className="stab-priv" aria-hidden="true" />}
            <TabState inst={inst} />
          </span>
          {showMeta && !iconOnly && (
            <span className="stab-meta">
              {owner && (
                <>
                  <span className={`stab-owner ${owner.mine ? 'mine' : 'other'} ellipsis`}>
                    <Avatar member={owner} size={12} />
                    <span className="ellipsis">{owner.label}</span>
                  </span>
                  {devName && <span className="stab-sep" aria-hidden="true">·</span>}
                </>
              )}
              {devName && (
                <span className="stab-dev ellipsis">
                  <span className="stab-dev-dot" aria-hidden="true" />
                  <span className="ellipsis">{devName}</span>
                </span>
              )}
            </span>
          )}
        </span>
      </button>
      {!iconOnly && (
        <button type="button" className="stab-x" onClick={(e) => onClose(e.currentTarget)} aria-label={t('sess.tab_close')} title={t('sess.tab_close')}>
          <X size={13} />
        </button>
      )}
    </div>
  );
}

/** 双击标签改名：挂上就跑一次改名（对话会话弹改名框，普通终端打开“修改”），然后卸掉。 */
function RunRename({ inst, onDone }) {
  const a = useActions(inst);
  useEffect(() => {
    a.rename?.();
    onDone();
  }, []);
  return null;
}
