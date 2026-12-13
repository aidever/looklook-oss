// 会话（首页）：左侧栏里的项目和会话列表、右边打开的会话。新会话是草稿页（Draft.jsx）：点“新会话”、项目上的 +
// 马上出现在当前项目里，写下第一句、回车才启动；草稿在侧栏这个项目最上面、标签栏最后各有一行。
// 项目下面是这个文件夹里的全部会话：在运行的，加上 Claude Code、Codex 存着的以前的对话（点一下接着聊），
// 侧栏每个项目只列最近几个，其余在项目页（Project.jsx）。
// 项目 = 某台电脑上的一个文件夹（见 shared/sessions.jsx）。电脑用颜色 + 系统图标区分（shared/brands.jsx）。
// 电脑上会话在右边打开，最近打开的几个在后台保持连接；手机上整页打开 /t/{id}（有按键条）。
import { AlertCircle, Check, ChevronDown, ChevronLeft, ChevronRight, ExternalLink, Link2, RotateCcw, Square, TextCursorInput, ChevronsDownUp, ChevronsUpDown, Container, Copy, Eraser, EyeOff, Folder, FolderPlus, History, Infinity as InfinityIcon, Laptop, Lightbulb, ListTree, Lock, Moon, PanelLeftClose, Pin, PinOff, Play, Plus, Search, Server, SlidersHorizontal, Trash2, Users, X } from 'lucide-react';
import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useStatus } from '../App.jsx';
import { api, deviceApi, rememberTerminals, rtcMode, terminalDevice } from '../shared/api.js';
import { setFocusedDevice } from '../shared/conn.js';
import { CHAT_LAUNCHES } from '../shared/chat.js';
import { DeviceAvatar, deviceColor, DeviceTag, LaunchIcon, SessionIcon } from '../shared/brands.jsx';
import { deviceName, osLabel, RenameDeviceDialog, useDevices } from '../shared/devices.jsx';
import { directName, useDirectShared } from '../shared/directShared.js';
import { errorText } from '../shared/i18n.js';
import { linkFailure, linkLabel, linkState, useLinks } from '../shared/paths.jsx';
import { isTouch } from '../shared/KeyBar.jsx';
import PopMenu from '../shared/PopMenu.jsx';
import { Link, useRouter } from '../shared/router.jsx';
import { IdleCleanupDialog } from '../shared/IdleCleanup.jsx';
import { baseName, customName, groupProjects, inputAt, isActive as isLive, isDraftProject, isSshProject, projectEntries, projectPath, RECENT_CONVS, sessionDir, sessionState, sessionTitle, sshHostOf, startedAt, useSessions } from '../shared/sessions.jsx';
import { IS_MAC, isMod, keyLabel } from '../shared/hotkeys.js';
import { useTabPrefs } from '../shared/tabPrefs.js';
import KeyHint from '../shared/KeyHint.jsx';
import { openSshHost, sshAddr, useSshHosts } from '../shared/sshHosts.js';
import { ErrorNote, Spinner, useToast } from '../shared/ui.jsx';
import { usePressActivate } from '../shared/press.js';
import { memberName, sessionOwner, useMe } from '../shared/me.jsx';
import { Avatar } from './Members.jsx';
import { AddProjectDialog } from './AddProject.jsx';
import { HomeScreenTip, Onboarding } from './Onboarding.jsx';
import { TipBar, useTip } from '../shared/tips.jsx';
import { CAN_FORK } from './History.jsx';
import { BackendNote, InstanceDialog, LogsDialog, useInstanceActions } from './Terminals.jsx';
import { TermPane } from './TerminalView.jsx';
import { useContextMenu } from '../shared/ContextMenu.jsx';
import { touchUi, useLayer } from '../shared/layers.js';

// 项目“⋯”里换个类型新建
export const QUICK_LAUNCHES = ['claude', 'codex', 'agy', 'shell'];
export const AI_TOOLS = ['codex', 'claude', 'agy'];
export const FULL_ACCESS = ['codex', 'claude', 'agy'];

/**
 * 新会话默认带不带全部权限（各人习惯不同）：这个项目里最近一个 AI 会话怎么开的就怎么开；项目里没有 AI 会话时，
 * 用在这个项目里新建时选过的；都没有用那台电脑的设置“新 AI 会话默认全部权限”。
 */
export function fullAccessFor(p, settings) {
  const last = (p?.items ?? []).filter((i) => FULL_ACCESS.includes(i.launch)).sort((a, b) => startedAt(b) - startedAt(a))[0];
  if (last) return Boolean(last.full_access);
  if (typeof p?.full_access === 'boolean') return p.full_access;
  return settings?.default_full_access ?? true;
}
const FOLD_KEY = 'looklook.fold';
const GROUP_KEY = 'looklook.groupby';
const DEVF_KEY = 'looklook.devfilter';
const QUERY_KEY = 'looklook.query';
const ONLINE_KEY = 'looklook.devonline';
const STATUS_KEY = 'looklook.sstatus';
// 按谁开的看（多人时，docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §10）：'' 全部、ME 只看我的、其他是某个成员的 id
const BY_KEY = 'looklook.sby';
const ME = '\u0001me';
// 会话栏顶上的标签：会话 / SSH（连 SSH 主机的会话按主机分在 SSH 下），记在浏览器里
const TAB_KEY = 'looklook.sidetab';
const SIDE_TABS = ['sessions', 'ssh'];
// 按项目看时每个项目最多列几个会话（按最近输入排的前几个；在运行的、等你处理的、正开着的不受限，照样列），多的折叠成“还有 N 个”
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
  const toast = useToast();
  const [dialog, setDialog] = useState(null);
  const [logs, setLogs] = useState(null);
  // 添加项目的弹窗（{ device }：先选中哪台电脑）
  const [adding, setAdding] = useState(null);
  // 草稿页要预先填好的（项目、类型）；nonce 让草稿页重新初始化
  const [start, setStart] = useState({ nonce: 0 });
  // 草稿页开着时它在哪个项目（{ device, workdir, container }）：侧栏、标签栏显示“新会话 · 草稿”
  const [draftAt, setDraftAt] = useState(null);
  /** 打开会话。preview：从会话栏单击打开，占预览标签（见 tabPrefs.js）；新标签插在当前标签右边。 */
  const openSession = (id, { preview = false } = {}) => {
    // 手机上整页打开
    if (!opensInPage()) return navigate(`/t/${id}`);
    s.openTab(id, { preview, after: path.match(/^\/s\/([^/]+)/)?.[1] ?? null });
    s.openRecent(id);
    s.requestFocus(id);
    if (path !== `/s/${id}`) navigate(`/s/${id}`);
  };
  /** 打开草稿页。没说在哪个项目时：在当前会话的项目里，已经在草稿页就留在那个项目。 */
  const newSession = (want = {}) => {
    let at = {};
    if (want.device === undefined && want.workdir === undefined && !want.container) {
      const inst = s.byId(path.match(/^\/s\/([^/]+)/)?.[1]);
      if (inst) {
        const device = devices.multi ? terminalDevice(inst.id) : null;
        at = inst.container ? { device, workdir: '', container: { ...inst.container, dir: inst.container.dir || '/' } } : { device, workdir: inst.workdir || sessionDir(inst) };
      } else if (draftAt) at = draftAt;
    }
    setStart((x) => ({ ...at, ...want, nonce: x.nonce + 1 }));
    navigate(opensInPage() ? '/' : '/new');
  };
  /** 在某个项目里开草稿。 */
  const draftIn = (p) => newSession(p.container ? { device: p.device, workdir: '', container: p.container } : { device: p.device, workdir: p.workdir });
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
      const decided = p.items.some((i) => FULL_ACCESS.includes(i.launch)) || typeof p.full_access === 'boolean';
      const full = FULL_ACCESS.includes(launch) && fullAccessFor(p, decided ? null : await settingsOf(p.device));
      const r = await client.post('/instances', {
        name: '',
        workdir: p.container ? '' : p.workdir,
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
      if (!p.container) s.touchProject(p.device, p.workdir, { launch });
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
      const inst = s.byId(c.instance_id);
      if (inst && !isLive(inst)) {
        await deviceApi(device).post(`/instances/${c.instance_id}/start`);
        s.reload();
      }
      openSession(c.instance_id);
      return;
    }
    const p = s.projects.find((x) => x.device === device && x.workdir === c.workdir);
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
    s.touchProject(device, c.workdir, { launch: c.agent });
    s.reload();
    s.reloadFolders();
    openSession(r.id);
    toast(t(fork ? 'hist.forked' : 'hist.continued', { name: r.name }), 'ok');
  };
  const value = {
    openSession,
    newSession,
    draftIn,
    draftAt,
    setDraftAt,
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
export function useActions(inst) {
  const s = useSessions();
  const ui = useSessionUi();
  return useInstanceActions(inst, { onChanged: s.reload, onRemember: s.rememberItem, onEdit: ui.edit, onLogs: ui.logs, onOpenHere: ui.openSession, onHide: s.hide });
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
function SessionRow({ inst, current, attn, devTag = false, recent = null }) {
  const me = useMe();
  const { t } = useTranslation();
  const devices = useDevices();
  const s = useSessions();
  const a = useActions(inst);
  // 启动失败：红点，悬停看原因
  const state = inst.error && !inst.running ? 'error' : sessionState(inst);
  const errorTitle = state === 'error' ? t(`instance.error.${inst.error}`, { defaultValue: t('instance.error.other') }) : undefined;
  const p = attn ? s.projectOf(inst) : null;
  const dev = (attn || devTag || recent) && devices.multi ? devices.byId(terminalDevice(inst.id)) : null;
  const when = inputAt(inst);
  const press = usePressActivate(a.primary, a.busy || !a.allowed);
  // 电脑上右键：和右边“更多”一样的菜单
  const rc = useContextMenu(() => a.menu(true));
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
      <button type="button" className="srow-main" {...press} disabled={a.busy || !a.allowed} aria-current={current ? 'page' : undefined} title={tip}>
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
        {devTag && !recent && dev && <RowDevice device={dev} />}
        {a.busy ? (
          <Spinner size={13} />
        ) : attn ? (
          <span className="badge badge-warn srow-pill">{t(inst.chat?.pending ? `chat.badge_${inst.chat.pending}` : 'chat.badge_tui')}</span>
        ) : (
          <>
            <StateDot state={state} title={errorTitle} />
            {when > 0 && !recent && <span className="srow-when">{shortAgo(t, when)}</span>}
          </>
        )}
      </button>
      <PopMenu items={a.menu(true)} className="btn btn-plain btn-icon srow-more" />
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
 * 侧栏里的一个以前的对话：点一下接着聊（新建一个会话接着它）。两分钟内还在写的可能正开在别处，先去项目页看提示再选。
 * 离线电脑上的（上次看到的）只显示。
 */
function ConvSideRow({ p, conv, devTag = false, recent = null }) {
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
    if (conv.live && !fork) return peek();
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
  const disabled = busy || off || !status.account.allowed;
  const press = usePressActivate(() => go(), disabled);
  const when = Date.parse(conv.updated_at) || 0;
  const menu = [
    { icon: Play, label: t('hist.continue'), onClick: () => go(), disabled },
    CAN_FORK.includes(conv.agent) && { icon: Copy, label: t('hist.fork'), onClick: () => go(true), disabled },
    { icon: ListTree, label: t('sess.peek'), onClick: peek },
    'sep',
    { icon: EyeOff, label: t('hist.hide'), onClick: hide },
  ];
  const devices = useDevices();
  const dev = devTag || (recent && devices.multi) ? devices.byId(p.device) : null;
  return (
    <div className={`srow srow-conv ${recent ? 'srow-recent' : ''} ${off ? 'srow-off' : ''}`}>
      <button type="button" className="srow-main" {...press} disabled={disabled} title={[conv.title, conv.last].filter(Boolean).join('\n')}>
        <LaunchIcon launch={conv.agent} size={16} className="srow-icon" />
        <span className="srow-text">
          <span className="ellipsis">{conv.title}</span>
          {recent && <RecentSub x={recent} device={dev} when={when} />}
        </span>
        {dev && !recent && <RowDevice device={dev} />}
        {busy ? <Spinner size={13} /> : when > 0 && !recent && <span className="srow-when">{shortAgo(t, when)}</span>}
      </button>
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

/** 合并的项目在哪几台电脑上：每台一个颜色点（离线的是空心），后面写“2 台”，有离线的写“1 台在线”。 */
function DeviceDots({ members }) {
  const { t } = useTranslation();
  const devices = useDevices();
  const on = members.filter((m) => !m.offline).length;
  const names = members.map((m) => `${deviceName(t, devices.byId(m.device))}${m.offline ? ` · ${t('devices.offline')}` : ''}`).join('\n');
  return (
    <span className="dev-dots" title={names}>
      {members.map((m) => (
        <span key={m.key} className={`dev-dot ${m.offline ? 'off' : ''}`} style={{ '--dc': deviceColor(devices, m.device) }} aria-hidden="true" />
      ))}
      <span>{on === members.length ? t('sess.n_devices', { count: members.length }) : t('sess.n_online', { count: on })}</span>
    </span>
  );
}

/**
 * 侧栏里的项目。`x` 是合成后的（见 SessionList）：多台电脑上的同一个仓库时 `x.merged`，
 * 标出是哪几台；+ 和菜单用 `p`（在线的里面最近用过的那台），新会话的草稿里能再换。
 */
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
  const merged = Boolean(x?.merged);
  const dev = devices.multi && !merged ? devices.byId(p.device) : null;
  const attn = !open && (x?.items ?? p.items).some((i) => sessionState(i) === 'attn');
  // 收起时：几个会话正在运行
  const liveN = open ? 0 : (x?.live?.length ?? 0);
  const members = x?.members ?? [p];
  const pinned = members.some((m) => m.pinned);
  const allowed = status.account.allowed && !p.offline;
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
    !p.container && { icon: pinned ? PinOff : Pin, label: t(pinned ? 'sess.unpin' : 'sess.pin'), onClick: () => members.filter((m) => !m.offline).forEach((m) => s.pinProject(m.device, m.workdir, !pinned)) },
    !merged && p.items.length === 0 && { icon: Trash2, label: t('sess.remove_project'), onClick: () => s.removeProject(p.device, p.workdir), danger: true },
      ];
  return (
    <div className={`prow ${p.offline ? 'offline' : ''}`} style={dev ? { '--dc': deviceColor(devices, dev.id) } : undefined}>
      <button
        type="button"
        className="prow-main"
        onClick={connect ? () => allowed && sshOpen(false) : onToggle}
        aria-expanded={connect ? undefined : open}
        title={merged ? [x.members[0].remote, ...members.map((m) => `${deviceName(t, devices.byId(m.device))}: ${m.workdir}`)].join('\n') : `${connect ? `${t('ssh.connect')} · ` : ''}${p.ssh ? `${t('ssh.group', { name: p.ssh.name })}${host ? ` · ${sshAddr(host)}` : ''}` : p.container ? `${p.container.name}:${p.container.dir}` : p.workdir}${dev ? ` · ${deviceName(t, dev)}` : ''}`}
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
        {pinned && <Pin size={12} className="prow-pin" aria-label={t('sess.pinned')} />}
        {attn && <span className="sdot sdot-attn" aria-label={t('sess.state.attn')} role="img" />}
        {liveN > 0 && (
          <span className="prow-live" title={t('sess.live_n', { count: liveN })}>
            <span className="sdot sdot-run" aria-hidden="true" />
            {liveN}
          </span>
        )}
        {showDevice && dev && <DeviceTag device={dev} />}
        {merged && <DeviceDots members={members} />}
        {p.offline && <span className="badge">{t('devices.offline')}</span>}
      </button>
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
    <>
    <div className="dhead">
      <button type="button" className="dhead-main" onClick={onToggle} aria-expanded={open}>
        <DeviceAvatar device={device} size={26} dot />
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
    {failure && (
      <p className="slist-note">
        {t(`error:${failure.reason}`, { defaultValue: t('devices.unreachable_note') })}{' '}
        <button type="button" className="slist-retry" onClick={failure.retry}>
          {t('devices.retry')}
        </button>
      </p>
    )}
    </>
  );
}

/** 还没开着窗口的 SSH 主机：当成一个空的“项目”放进 SSH 标签（ProjectRow 点一下就连）。 */
function sshHostEntry(h) {
  const p = { key: `sshhost:${h.device ?? ''}:${h.id}`, device: h.device ?? null, workdir: `ssh://${h.id}`, name: h.name, ssh: { id: h.id, name: h.name }, launch: 'custom', items: [], convs: [], total: 0 };
  return { key: p.key, p, members: [p], merged: false, live: [], rest: [], count: 0, items: [], pinned: false, active: false, used: 0, convAt: 0 };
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

/** 看哪几台电脑：空数组是全部。旧版存的是一个 id 字符串（'all' 或某台电脑）。 */
function readDevFilter() {
  const v = readStore(localStorage, DEVF_KEY, []);
  if (Array.isArray(v)) return v.filter((x) => typeof x === 'string');
  return typeof v === 'string' && v !== 'all' ? [v] : [];
}
const STATUS = ['all', 'attn', 'running', 'rest'];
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
 * 电脑筛选（docs/UI_REDESIGN_2026-10.md §2.3）：一个下拉，可以多选、搜、只看在线的；每行有颜色、系统、连接状态和会话个数。
 * `value` 是选中的电脑（空 = 全部），`counts` 是每台的会话个数。
 */
function DeviceFilter({ value, onChange, online, onOnline, counts }) {
  const { t } = useTranslation();
  const { navigate } = useRouter();
  const devices = useDevices();
  const direct = useDirectShared();
  const links = useLinks();
  const { open, setOpen, ref } = usePopover();
  const [q, setQ] = useState('');
  const all = value.length === 0;
  const picked = devices.items.filter((d) => value.includes(d.id));
  const label = all ? t('sess.all_devices') : picked.length === 1 ? deviceName(t, picked[0]) : t('sess.n_devices_picked', { count: picked.length });
  const words = q.trim().toLowerCase();
  const shown = devices.items.filter((d) => !words || [deviceName(t, d), d.os, osLabel(d.os)].filter(Boolean).join(' ').toLowerCase().includes(words));
  const shownDirect = direct.filter((d) => !words || [directName(d), d.url].filter(Boolean).join(' ').toLowerCase().includes(words));
  const toggle = (id) => {
    const next = all ? [id] : value.includes(id) ? value.filter((x) => x !== id) : [...value, id];
    onChange(next.length === devices.items.length ? [] : next);
  };
  const active = !all || online;
  return (
    <div className="sfilter" ref={ref}>
      <button type="button" className={`sfilter-chip ${active ? 'on' : ''}`} onClick={() => setOpen(!open)} aria-expanded={open} aria-haspopup="dialog">
        {picked.length === 1 ? <DeviceAvatar device={picked[0]} size={16} /> : <Laptop size={14} aria-hidden="true" />}
        <span className="ellipsis">{label}</span>
        {online && <span className="sfilter-note">{t('sess.online_only_short')}</span>}
        <ChevronDown size={13} aria-hidden="true" />
      </button>
      {active && (
        <button type="button" className="sfilter-clear" onClick={() => { onChange([]); onOnline(false); }} aria-label={t('sess.filter_clear')} title={t('sess.filter_clear')}>
          <X size={12} />
        </button>
      )}
      {open && (
        <div className="sfilter-pop" role="dialog" aria-label={t('sess.dev_filter')}>
          {devices.items.length + direct.length > 6 && (
            <label className="slist-search sfilter-search">
              <Search size={14} aria-hidden="true" />
              <input type="search" value={q} onChange={(e) => setQ(e.target.value)} placeholder={t('sess.dev_search')} aria-label={t('sess.dev_search')} spellCheck={false} autoFocus={!isTouch()} />
            </label>
          )}
          {devices.multi && (
            <button type="button" className="sfilter-row" role="menuitemcheckbox" aria-checked={all} onClick={() => onChange([])}>
              <span className={`sfilter-box ${all ? 'on' : ''}`} aria-hidden="true">{all && <Check size={12} />}</span>
              <span className="grow">{t('sess.all_devices')}</span>
              <span className="sfilter-count">{Object.values(counts).reduce((a, b) => a + b, 0)}</span>
            </button>
          )}
          <div className="sfilter-list">
            {shown.map((d) => {
              const on = !all && value.includes(d.id);
              const state = linkState(d, links);
              return (
                <div key={d.id} className="sfilter-line">
                  <button type="button" className="sfilter-row" role="menuitemcheckbox" aria-checked={on} onClick={() => toggle(d.id)}>
                    <span className={`sfilter-box ${on ? 'on' : ''}`} aria-hidden="true">{on && <Check size={12} />}</span>
                    <DeviceAvatar device={d} size={20} dot />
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
                    <span className="sfilter-count">{counts[d.id] ?? 0}</span>
                  </button>
                  <button type="button" className="sfilter-only" onClick={() => { onChange([d.id]); setOpen(false); }} title={t('sess.only_this')}>
                    {t('sess.only')}
                  </button>
                </div>
              );
            })}
            {shownDirect.map((d) => (
              <div key={d.id} className="sfilter-line">
                <a className="sfilter-row" href={d.url} target="_blank" rel="noopener noreferrer" onClick={() => setOpen(false)}>
                  <DeviceAvatar device={{ id: d.id, name: directName(d), shared: true }} size={20} />
                  <span className="grow sfilter-name">
                    <span className="ellipsis">{directName(d)}</span>
                    <span className="sfilter-sub ellipsis">{t('shared.direct_badge')} · {d.url}</span>
                  </span>
                  <ExternalLink size={14} className="muted" aria-hidden="true" />
                </a>
              </div>
            ))}
            {shown.length === 0 && shownDirect.length === 0 && <p className="slist-note">{t('sess.no_match')}</p>}
          </div>
          {devices.multi && (
            <label className="sfilter-toggle">
              <input type="checkbox" checked={online} onChange={(e) => onOnline(e.target.checked)} />
              {t('sess.online_only')}
            </label>
          )}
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

function StatusFilter({ value, onChange }) {
  const { t } = useTranslation();
  const { open, setOpen, ref } = usePopover();
  const on = value !== 'all';
  return (
    <div className="sfilter" ref={ref}>
      <button type="button" className={`sfilter-chip ${on ? 'on' : ''}`} onClick={() => setOpen(!open)} aria-expanded={open} aria-haspopup="menu">
        <span className={`sdot sdot-${value === 'attn' ? 'attn' : value === 'running' ? 'working' : value === 'rest' ? 'stopped' : 'idle'}`} aria-hidden="true" />
        <span className="ellipsis">{t(`sess.status.${value}`)}</span>
        <ChevronDown size={13} aria-hidden="true" />
      </button>
      {on && (
        <button type="button" className="sfilter-clear" onClick={() => onChange('all')} aria-label={t('sess.filter_clear')} title={t('sess.filter_clear')}>
          <X size={12} />
        </button>
      )}
      {open && (
        <div className="sfilter-pop sfilter-pop-sm" role="menu">
          {STATUS.map((k) => (
            <button key={k} type="button" className="sfilter-row" role="menuitemradio" aria-checked={value === k} onClick={() => { onChange(k); setOpen(false); }}>
              <Check size={14} aria-hidden="true" style={{ visibility: value === k ? 'visible' : 'hidden' }} />
              <span className="grow">{t(`sess.status.${k}`)}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/** 项目和会话列表（电脑上的会话栏、手机首页共用）：标题、搜索、电脑和状态筛选，下面是等你处理、项目。 */
export function SessionList({ currentId, onCollapse }) {
  const links = useLinks();
  const { t } = useTranslation();
  const { navigate } = useRouter();
  const devices = useDevices();
  const s = useSessions();
  const ui = useSessionUi();
  const [query, setQueryState] = useState(() => readStore(sessionStorage, QUERY_KEY, ''));
  const setQuery = (q) => {
    setQueryState(q);
    writeStore(sessionStorage, QUERY_KEY, q);
  };
  const [groupBy, setGroupByState] = useState(() => {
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
  const [devFilter, setDevFilterState] = useState(readDevFilter);
  const setDevFilter = (v) => {
    setDevFilterState(v);
    writeStore(localStorage, DEVF_KEY, v);
  };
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
  const directShared = useDirectShared();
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
  const [cleanup, setCleanup] = useState(false);
  // 项目里点开了“还有 N 个”的（只记在这次打开的页面里）
  const [expand, setExpand] = useState({});
  const [fold, setFoldState] = useState(() => readStore(localStorage, FOLD_KEY, {}));
  const setFold = (key, open) =>
    setFoldState((f) => {
      const next = { ...f, [key]: open };
      writeStore(localStorage, FOLD_KEY, next);
      return next;
    });
  const isOpen = (x) => fold[x.key] ?? (topKeys.has(x.key) || x.items.some((i) => i.id === currentId || sessionState(i) === 'attn'));
  const match = matcher(query, t);
  const convMatch = convMatcher(query, t);
  const multi = devices.multi;
  // 选中的电脑里已经不在列表里的（换了账户、删掉了）不算
  const picked = multi ? devFilter.filter((id) => devices.items.some((d) => d.id === id)) : [];
  const devOk = (dev) => !multi || ((picked.length === 0 || picked.includes(dev)) && (!onlineOnly || devices.byId(dev)?.online));
  // 状态筛选：等你处理、正在运行只看在运行的会话；“停了的和以前的对话”只看其余的
  const byOk = (i) => !by || sessionOwner(i) === by;
  const instOk = (i) => byOk(i) && (status === 'attn' ? sessionState(i) === 'attn' : status === 'running' ? isLive(i) : status === 'rest' ? !isLive(i) : true) && (!match || match(i));
  // 以前的对话没有签名：按人看时不列
  const restOk = status !== 'attn' && status !== 'running';
  const filtering = Boolean(match) || status !== 'all' || Boolean(by);
  // 搜索、按状态筛选时项目默认都展开（符合的都看得到），点了也能收起；只记在这一次筛选里，不改平时的折叠
  const [filterFold, setFilterFold] = useState({});
  const filterKey = `${query.trim()}|${status}|${by}`;
  const [seenFilter, setSeenFilter] = useState(filterKey);
  if (seenFilter !== filterKey) {
    setSeenFilter(filterKey);
    setFilterFold({});
  }
  // 按项目看时，多台电脑上的同一个仓库合成一个项目（只在选中的电脑里合，见 groupProjects）
  const mine = s.projects.filter((p) => devOk(p.device) && isSshProject(p) === ssh);
  const groups = multi && groupBy === 'project' && !ssh ? groupProjects(mine, true) : mine.map((p) => ({ key: p.key, name: p.name, members: [p], primary: p }));
  // 每个项目合成的会话列表（见 projectEntries），每一行记着是哪台电脑上的（r.m）；离线那台的排在后面。
  // 搜索、按状态筛选时只留符合的，项目名符合搜索的整个留着
  const byAt = (a, b) => b.at - a.at;
  const projects = groups
    .map((g) => {
      const parts = g.members.map((m) => {
        const e = projectEntries(m);
        const tag = (r) => ({ ...r, m });
        const live = e.live.map(tag).filter((r) => instOk(r.inst));
        const rest = restOk ? e.rest.map(tag).filter((r) => (r.kind === 'inst' ? instOk(r.inst) : !by && (!match || convMatch(r.conv)))) : [];
        return { m, live, rest, count: e.count };
      });
      const ms = g.members;
      return {
        key: g.key,
        p: g.primary,
        members: ms,
        merged: ms.length > 1,
        live: parts.flatMap((x) => x.live),
        rest: [...parts.filter((x) => !x.m.offline).flatMap((x) => x.rest).sort(byAt), ...parts.filter((x) => x.m.offline).flatMap((x) => x.rest).sort(byAt)],
        count: parts.reduce((n, x) => n + x.count, 0),
        pinned: ms.some((m) => m.pinned),
        active: ms.some((m) => m.active),
        used: Math.max(...ms.map((m) => m.used)),
        convAt: Math.max(...ms.map((m) => m.convAt)),
        items: ms.flatMap((m) => m.items),
      };
    })
    .filter((x) => (!filtering ? true : x.live.length + x.rest.length > 0 || (match && status === 'all' && !by && x.p.name.toLowerCase().includes(query.trim().toLowerCase()))));
  const topKeys = new Set([...projects].sort((a, b) => Math.max(b.used, b.convAt) - Math.max(a.used, a.convAt)).slice(0, 3).map((x) => x.key));
  const attnAll = status === 'rest' ? [] : s.items.filter((i) => sessionState(i) === 'attn' && byOk(i) && devOk(multi ? terminalDevice(i.id) : null) && (!match || match(i)));
  const attn = attnAll.filter((i) => Boolean(sshHostOf(i)) === ssh);
  // 另一个标签下有等你处理的：标签上亮个点
  const otherAttn = attnAll.length > attn.length;
  // 每台电脑的会话个数（电脑筛选里显示）
  const counts = {};
  for (const p of s.projects) counts[p.device] = (counts[p.device] ?? 0) + p.items.length;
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
    const drafting = x.members.some((m) => isDraftProject(m, ui.draftAt));
    const open = drafting || (filtering ? (filterFold[x.key] ?? true) : isOpen(x));
    const toggle = () => (filtering ? setFilterFold((f) => ({ ...f, [x.key]: !open })) : setFold(x.key, !open));
    // 前 SIDE_SHOW 个 + 排在后面但在运行、等你处理、正开着的；其余折叠成“还有 N 个”，点开就地展开（筛选时全列）
    const all = [...x.live, ...x.rest].sort(byAt).filter((r) => !r.m.offline || r.kind === 'conv');
    const keep = (r, n) => n < SIDE_SHOW || (r.kind === 'inst' && (isLive(r.inst) || r.inst.id === currentId || sessionState(r.inst) === 'attn'));
    const expanded = filtering || expand[x.key];
    const shown = expanded ? all : all.filter(keep);
    const hidden = all.length - shown.length;
    // 侧栏只带着最近几个以前的对话，再多的去项目页
    const more = filtering ? 0 : x.count - all.length;
    // 合并的项目：每行标上是哪台电脑的
    const row = (r) =>
      r.kind === 'inst' ? <SessionRow key={r.key} inst={r.inst} current={r.inst.id === currentId} devTag={x.merged} /> : <ConvSideRow key={r.key} p={r.m} conv={r.conv} devTag={x.merged} />;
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
        {open && hidden > 0 && (
          <button type="button" className="slist-more" onClick={() => setExpand((e) => ({ ...e, [x.key]: true }))}>
            {t('sess.side_more', { count: hidden })}
          </button>
        )}
        {open && !filtering && expand[x.key] && all.some((r, n) => !keep(r, n)) && (
          <button type="button" className="slist-more slist-less" onClick={() => setExpand((e) => ({ ...e, [x.key]: false }))}>
            {t('sess.side_less')}
          </button>
        )}
        {open && (expanded || hidden === 0) && more > 0 && !p.offline && (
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
  const showDev = multi && picked.length !== 1;
  let body;
  if (s.loading || (ssh && !sshHosts.loaded && sshRows.length === 0)) {
    body = <div className="slist-loading"><Spinner size={16} /></div>;
  } else if (ssh) {
    body = (
      <>
        {sshRows.map((r) => renderProject(r.x, showDev, r.h))}
        {sshRows.length === 0 && !filtering && (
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
    // 最近：不分项目，在运行的、停了的终端和以前的对话放在一起，按你最近一次输入排（以前的对话按它最后写的时间）。
    // 每行下面小字标出项目（颜色点 + 名字）；在运行、等你处理看右边的状态点，等你处理的另外在上面列出来
    // 以前的对话每个项目（每台电脑）只放最近 RECENT_CONVS 个，再多的去“以前的对话”里看
    const convCap = (rs) => {
      const n = new Map();
      return rs.filter((r) => r.kind !== 'conv' || filtering || (n.set(r.m, (n.get(r.m) ?? 0) + 1), n.get(r.m) <= RECENT_CONVS));
    };
    const rows = projects.flatMap((x) => [...x.live, ...convCap(x.rest)].map((r) => ({ ...r, x }))).filter((r) => !r.m.offline || r.kind === 'conv');
    rows.sort(byAt);
    const max = filtering ? rows.length : RECENT_SHOW;
    body = (
      <section className="sproject srecent" aria-label={t('sess.view.recent')}>
        {ui.draftAt && <DraftSideRow />}
        {rows.slice(0, max).map((r) =>
          r.kind === 'inst' ? <SessionRow key={r.key} inst={r.inst} current={r.inst.id === currentId} recent={r.x} /> : <ConvSideRow key={r.key} p={r.m} conv={r.conv} recent={r.x} />,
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
    groupBy !== 'recent' && projects.length > 0 && { icon: allOpen ? ChevronsDownUp : ChevronsUpDown, label: t(allOpen ? 'sess.fold_all' : 'sess.unfold_all'), onClick: foldAll },
    { icon: FolderPlus, label: t('sess.add_project'), onClick: () => ui.addProject() },
    { icon: History, label: t('hist.title'), onClick: () => navigate('/history') },
    'sep',
    { icon: Eraser, label: t('idle.menu'), onClick: () => setCleanup(true) },
  ];
  const searchable = s.items.length > 0 || s.projects.length > 3 || s.projects.some((p) => p.total > 0) || (ssh && sshHosts.hosts.length > 3);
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
        {searchable && (
          <label className="slist-search">
            <Search size={15} aria-hidden="true" />
            <input type="search" value={query} onChange={(e) => setQuery(e.target.value)} onKeyDown={(e) => e.key === 'Escape' && setQuery('')} placeholder={t(ssh ? 'sess.search_ssh' : 'sess.search')} aria-label={t(ssh ? 'sess.search_ssh' : 'sess.search')} spellCheck={false} />
            <button type="button" className="slist-kbd" onClick={(e) => { e.preventDefault(); window.dispatchEvent(new Event('ll-quick-switch')); }} title={t('qs.title')}>
              {keyLabel('mod+K')}
            </button>
          </label>
        )}
        {(multi || directShared.length > 0 || searchable || s.projects.length > 0 || signing) && (
          <div className="sfilters" role="group" aria-label={t('sess.filters')}>
            {!ssh && s.projects.length > 0 && <ViewSwitch value={groupBy === 'device' && !multi ? 'project' : groupBy} onChange={setGroupBy} multi={multi} />}
            {(multi || directShared.length > 0) && <DeviceFilter value={picked} onChange={setDevFilter} online={onlineOnly} onOnline={setOnline} counts={counts} />}
            {(multi || searchable) && <StatusFilter value={status} onChange={setStatus} />}
            {signing && !ssh && <PersonFilter value={byState} onChange={setBy} people={people} me={me} />}
          </div>
        )}
      </div>
      <div className="slist-body">
        {rtcMode && multi && groupBy !== 'device' && <UnreachableStrip devices={devices} devOk={devOk} />}
        {s.error && <ErrorNote error={s.error} />}
        <SessionTips attn={attn.length > 0} />
        {attn.length > 0 && (
          <section className="sattn" aria-label={t('sess.attention')}>
            <h3 className="slist-label slist-label-warn">
              <AlertCircle size={13} aria-hidden="true" />
              {t('sess.attention')} · {attn.length}
            </h3>
            {attn.map((i) => <SessionRow key={i.id} inst={i} attn current={i.id === currentId} />)}
          </section>
        )}
        {/* 上面有“需要你处理”时才加小标题分开；平时上面的“项目 / 最近”已经说明了下面是什么 */}
        {attn.length > 0 && projects.length > 0 && (
          <h3 className="slist-label slist-label-head">{t(ssh ? 'ssh.title' : groupBy === 'recent' ? 'sess.recent_head' : groupBy === 'device' && multi ? 'sess.by_device' : 'sess.projects')}</h3>
        )}
        {body}
        {!s.loading && filtering && (ssh ? sshRows.length : projects.length) === 0 && attn.length === 0 && <p className="slist-note">{t('sess.no_match')}</p>}
        {match && !ssh && (
          <button type="button" className="btn btn-plain slist-hist" onClick={() => navigate(`/history?q=${encodeURIComponent(query.trim())}`)}>
            <History size={14} aria-hidden="true" />
            <span className="ellipsis">{t('hist.search_in', { q: query.trim() })}</span>
          </button>
        )}
        {!s.loading && !filtering && !ssh && !s.projects.some((p) => !isSshProject(p)) && (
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

function UnreachableStrip({ devices, devOk }) {
  const { t } = useTranslation();
  const links = useLinks();
  const failed = devices.items.filter((d) => d.online && devOk(d.id) && linkState(d, links) === 'failed');
  if (!failed.length) return null;
  return (
    <div className="slist-warn-list">
      {failed.map((d) => {
        const fail = linkFailure(d, links);
        return (
          <div key={d.id} className="slist-warn" role="status">
            <span className="dot bad" aria-hidden="true" />
            <span className="ellipsis">{t('devices.unreachable_strip', { name: deviceName(t, d) })}</span>
            {fail && (
              <button type="button" className="link-button" onClick={fail.retry}>
                {t('devices.retry')}
              </button>
            )}
          </div>
        );
      })}
    </div>
  );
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
      <SessionList />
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
  });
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

function tabDeviceInfo(id, devices, status, t) {
  const devId = devices.multi ? terminalDevice(id) : null;
  const dev = (devId ? devices.byId(devId) : null) ?? devices.byId(terminalDevice(id)) ?? devices.items[0] ?? null;
  const name = dev ? deviceName(t, dev) : status?.settings?.device_name || status?.device?.name || t('devices.this_computer');
  return { devId, dev, name };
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
export function SessionTabs({ activeId }) {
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
  useDismiss(ctxRef, Boolean(ctx), () => setCtx(null));
  useDismiss(allRef, all, () => setAll(false));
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
  }, [activeId, s.tabs.length]);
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
  const draftOn = Boolean(ui.draftAt);
  useLayoutEffect(() => {
    const el = bar.current;
    if (!el) return undefined;
    const measure = () => {
      if (frozenRef.current) return;
      const pinN = s.tabs.filter((id) => pinned.includes(id)).length;
      const rest = s.tabs.length - pinN + (draftOn ? 1 : 0);
      const w = el.clientWidth - pinN * TAB_ICON_W;
      if (rest === 0 || w / rest >= TAB_MIN) setFullN(Infinity);
      else setFullN(Math.max(0, Math.floor((w - rest * TAB_ICON_W) / (TAB_MIN - TAB_ICON_W))) - (draftOn ? 1 : 0));
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [order, pinned.join(','), draftOn, frozen]);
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
  cycleRef.current = (step) => {
    if (!opensInPage() || s.tabs.length === 0) return false;
    const at = s.tabs.indexOf(activeId);
    const next = at < 0 ? (step > 0 ? 0 : s.tabs.length - 1) : (at + step + s.tabs.length) % s.tabs.length;
    ui.openSession(s.tabs[next]);
    return true;
  };
  nthRef.current = (n) => {
    if (!opensInPage() || s.tabs.length === 0) return false;
    const id = n === 9 ? s.tabs[s.tabs.length - 1] : s.tabs[n - 1];
    if (!id) return false;
    ui.openSession(id);
    return true;
  };
  if (!opensInPage() || s.tabs.length === 0) return null;
  function close(ids, opts) {
    setCtx(null);
    s.closeTabs(ids, opts);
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
    const { name: devName } = tabDeviceInfo(inst.id, devices, status, t);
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
    const { name: devName } = tabDeviceInfo(id, devices, status, t);
    const owner = tabOwnerInfo(i, me, t);
    return [sessionTitle(i), i?.name, owner?.name, owner?.label, devName, sessionDir(i), i?.container?.name, i?.launch].filter(Boolean).join(' ').toLowerCase().includes(words);
  };
  // ▾ 列表：要你处理的 → 在跑的 → 其他（组内按标签顺序），最后是最近收起的
  const openListed = s.tabs.filter(matches);
  const groups = [
    ['attn', openListed.filter((id) => ATTN_STATES.has(stateOf(id)))],
    ['busy', openListed.filter((id) => BUSY_STATES.has(stateOf(id)))],
    ['other', openListed.filter((id) => !ATTN_STATES.has(stateOf(id)) && !BUSY_STATES.has(stateOf(id)))],
  ].filter(([, ids]) => ids.length);
  const closedListed = s.closedTabs.filter((x) => s.known(x.id) && matches(x.id)).slice(0, 10);
  const flat = [...groups.flatMap(([, ids]) => ids.map((id) => ({ id }))), ...closedListed.map((x) => ({ id: x.id, closed: true }))];
  const pickRow = (row) => {
    if (!row) return;
    if (row.closed) return reopen(row.id);
    setAll(false);
    ui.openSession(row.id);
  };
  const draftDevId = devices.multi ? ui.draftAt?.device ?? null : null;
  const draftDev = (draftDevId ? devices.byId(draftDevId) : null) ?? devices.items[0] ?? null;
  const draftDevName = draftDev ? deviceName(t, draftDev) : status?.settings?.device_name || status?.device?.name || t('devices.this_computer');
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
    const maxX = Math.max(8, (typeof window !== 'undefined' ? window.innerWidth : 1200) - 204);
    const maxY = Math.max(8, (typeof window !== 'undefined' ? window.innerHeight : 800) - 320);
    setCtx({ id, x: Math.min(x, maxX), y: Math.min(y, maxY) });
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
  const ctxAt = ctx ? s.tabs.indexOf(ctx.id) : -1;
  const unpinned = (ids) => ids.filter((x) => !pinned.includes(x));
  return (
    <div
      className="stabs"
      data-compact={showMeta ? undefined : ''}
      data-frozen={frozen ? '' : undefined}
      style={frozen ? { '--stab-w': `${frozen}px` } : undefined}
      onMouseLeave={() => frozenRef.current && setFrozen(0)}
    >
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
                onMenu={(x, y) => openCtx(id, x, y)}
                onRename={() => setRenaming(id)}
              />
            );
          })}
          {ui.draftAt && (
            <div className="stab on stab-draft" style={draftDevId ? { '--dc': deviceColor(devices, draftDevId) } : undefined}>
              <span className="stab-main" role="tab" aria-selected="true" focusgroupstart="">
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
                          <span className="stab-sep" aria-hidden="true">·</span>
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
              </span>
              <button type="button" className="stab-x" onClick={() => s.tabs.length && ui.openSession(s.tabs[s.tabs.length - 1])} aria-label={t('draft.close')} title={t('draft.close')}>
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
        <button type="button" className="btn btn-plain btn-icon stabs-more" onClick={() => setAll(!all)} aria-expanded={all} aria-label={t('sess.tabs_all')} title={t('sess.tabs_all')}>
          <ChevronDown size={15} />
          <span className="stabs-count">{s.tabs.length}</span>
          {attnIds.length > 0 && <span className="stabs-alert-dot" aria-hidden="true" />}
        </button>
        {all && (
          <div className="stabs-all" role="dialog" aria-label={t('sess.tabs_all')}>
            <label className="slist-search">
              <Search size={14} aria-hidden="true" />
              <input
                type="search"
                value={q}
                onChange={(e) => setQ(e.target.value)}
                onKeyDown={(e) => {
                  if (!flat.length) return;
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
            <div className="stabs-list">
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
                        onClose={() => close([id])}
                      />
                    );
                  })}
                </div>
              ))}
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
            <div className="stabs-all-foot">
              <span className="muted small">{t('sess.tabs_keys', { reopen: keyLabel('mod+shift+T'), cycle: 'Ctrl+Tab', nth: keyLabel('mod+1…9') })}</span>
              <button type="button" className="btn btn-plain btn-sm stabs-close-all" onClick={() => { setAll(false); close(unpinned(s.tabs)); }} disabled={unpinned(s.tabs).length === 0}>
                {t('sess.tabs_close_all')}
              </button>
            </div>
          </div>
        )}
      </div>
      {renaming && s.known(renaming) && <RunRename key={renaming} inst={s.known(renaming)} onDone={() => setRenaming(null)} />}
      {ctx && (
        <TabCtxMenu
          menuRef={ctxRef}
          ctx={ctx}
          pinned={pinned.includes(ctx.id)}
          preview={ctx.id === previewId}
          onPin={(on) => pin(ctx.id, on)}
          onKeep={() => {
            setCtx(null);
            s.keepTab(ctx.id);
          }}
          onDone={() => setCtx(null)}
          onClose={() => close([ctx.id])}
          othersN={unpinned(s.tabs.filter((x) => x !== ctx.id)).length}
          rightN={unpinned(s.tabs.slice(ctxAt + 1)).length}
          allN={unpinned(s.tabs).length}
          onCloseOthers={() => close(unpinned(s.tabs.filter((x) => x !== ctx.id)))}
          onCloseRight={() => close(unpinned(s.tabs.slice(ctxAt + 1)))}
          onCloseAll={() => close(unpinned(s.tabs))}
        />
      )}
    </div>
  );
}

/** 右键菜单。会话还没取到时只有关闭类的项。 */
function TabCtxMenu({ menuRef, ctx, pinned, preview, onPin, onKeep, onDone, onClose, othersN, rightN, allN, onCloseOthers, onCloseRight, onCloseAll }) {
  const { t } = useTranslation();
  const s = useSessions();
  const inst = s.known(ctx.id);
  return (
    <div className="pop-menu stabs-ctx" ref={menuRef} role="menu" style={{ left: ctx.x, top: ctx.y }}>
      <button type="button" role="menuitem" onClick={() => onPin(!pinned)}>
        {pinned ? <PinOff size={14} aria-hidden="true" /> : <Pin size={14} aria-hidden="true" />}
        {t(pinned ? 'sess.tab_unpin' : 'sess.tab_pin')}
      </button>
      {preview && (
        <button type="button" role="menuitem" onClick={onKeep}>
          <Check size={14} aria-hidden="true" />
          {t('sess.tab_keep')}
        </button>
      )}
      {inst && <TabInstItems inst={inst} onDone={onDone} />}
      <hr />
      <button type="button" role="menuitem" onClick={onClose}>
        <X size={14} aria-hidden="true" />
        {t('sess.tab_close')}
      </button>
      <button type="button" role="menuitem" onClick={onCloseOthers} disabled={othersN === 0}>
        <span className="stabs-ctx-pad" aria-hidden="true" />
        {t('sess.tabs_close_others')}
      </button>
      <button type="button" role="menuitem" onClick={onCloseRight} disabled={rightN === 0}>
        <span className="stabs-ctx-pad" aria-hidden="true" />
        {t('sess.tabs_close_right')}
      </button>
      <button type="button" role="menuitem" onClick={onCloseAll} disabled={allN === 0}>
        <span className="stabs-ctx-pad" aria-hidden="true" />
        {t('sess.tabs_close_all')}
      </button>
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
function TabListRow({ id, active, picked, pinned, closed, title, onHover, onOpen, onClose }) {
  const { t } = useTranslation();
  const s = useSessions();
  const devices = useDevices();
  const { status } = useStatus();
  const me = useMe();
  const inst = s.known(id);
  const owner = tabOwnerInfo(inst, me, t);
  const { name: devName } = tabDeviceInfo(id, devices, status, t);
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

function SessionTab({ id, index, active, pinned, preview, compact, showMeta, title, dragging, dropSide, onDragStart, onDragOver, onDragEnd, onDrop, onClose, onMenu, onRename }) {
  const { t } = useTranslation();
  const s = useSessions();
  const ui = useSessionUi();
  const devices = useDevices();
  const { status } = useStatus();
  const me = useMe();
  const inst = s.known(id);
  const state = tabStateName(inst);
  const { devId: dev, name: devName } = tabDeviceInfo(id, devices, status, t);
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
        e.preventDefault();
        onMenu(e.clientX, e.clientY);
      }}
    >
      <button
        type="button"
        role="tab"
        aria-selected={active}
        focusgroupstart={active ? '' : undefined}
        className="stab-main"
        {...press}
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
