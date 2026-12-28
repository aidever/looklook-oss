import { consoleHost, consoleKey, consolePath } from './consoleHost.js';
// 多设备（服务端 docs/05 §9）：远程打开时，同一个账户可能有好几台电脑在线。
// 终端页合并显示所有电脑的终端；本机网页、设置、系统等按电脑的页面用顶栏的“电脑”切换，选择记在 sessionStorage。
// 本机 App 也一样：列表由这台电脑向平台取，发给其他电脑的请求经它转过去（客户端 rtc/outbound.rs）。
// 局域网打开时列表为空，只有一台电脑时界面与单设备完全一样。
import { Check, ChevronDown, Cloud, ExternalLink, HelpCircle, Laptop, Monitor, Plus, X } from 'lucide-react';
import { createContext, useCallback, useContext, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { configureDevices, deviceApi, fetchDevices, localApi, rtcMode, SHARED_DEVICES_EVENT } from './api.js';
import { pathDevice, readStoredScope, resolveDeviceScope, writeStoredScope } from './deviceScope.js';
import { rememberDevices, snapDevices } from './snapshot.js';
import { DeviceAvatar } from './brands.jsx';
import { linkLabel, PathDot, PathLine, useLinks } from './paths.jsx';
import { query, useRouter } from './router.jsx';
import { useSpace } from './spaceApi.js';
import { useTip } from './tips.jsx';
import { Button, ErrorNote, Field, Modal, Row, Spinner, Switch, useAction, useToast } from './ui.jsx';

const KEY = consoleKey('looklook.device');
const NONE = { ready: true, multi: false, localOnly: false, pinned: null, canLocalOnly: false, setLocalOnly: async () => {}, items: [], def: null, selected: null, scope: 'all', setScope: () => {}, max: null, select: () => {}, byId: () => null };
const Ctx = createContext(NONE);

export function useDevices() {
  return useContext(Ctx);
}

// Never open a named directory on whichever computer happened to be
// selected when the link was opened. Wait for the list, then verify it.
export function usePathDevice({ followSelection = false, device } = {}) {
  const devices = useDevices();
  const { search, navigate } = useRouter();
  const { t } = useTranslation();
  const requested = device === undefined ? query(search, 'd') : device;
  if (requested && (!devices.ready || devices.resolving)) return { notice: <Spinner size={20} /> };
  const result = pathDevice(devices, requested);
  const different = followSelection && result.device && result.device !== devices.selected;
  if (!result.blocked && !result.offline && !different) return result;
  const target = devices.byId(requested);
  const name = target ? deviceName(t, target) : requested;
  return { notice: (
    <div className="shell stack" role="alert">
      <p>{t('devices.path_unavailable', { name })}</p>
      <div className="inline">
        {different && !result.offline && <Button onClick={() => devices.select(requested)}>{t('devices.path_switch', { name })}</Button>}
        <Button variant="ghost" onClick={() => navigate('/devices')}>{t('acct.computers')}</Button>
        <Button variant="ghost" onClick={() => navigate('/')}>{t('proj.back')}</Button>
      </div>
    </div>
  ) };
}

/** 记住的电脑；地址带 ?d={id}（“电脑”页、看看网页上指定了某台电脑的链接）时用它，并从地址里去掉。 */
function stored() {
  const u = new URL(window.location.href);
  const want = u.searchParams.get('d');
  if (want) {
    store(want);
    try {
      if (readStoredScope(localStorage) !== 'all') writeStoredScope(localStorage, want);
    } catch { /* storage unavailable */ }
    if (['/project','/docs','/files'].includes(consolePath(u.pathname))) return want;
    u.searchParams.delete('d');
    window.history.replaceState(window.history.state, '', u.pathname + u.search + u.hash);
    return want;
  }
  // 记在这个浏览器里（关掉再开、新标签页都还是它）；以前只记在当前标签页里，换个标签就回到默认电脑
  try {
    return localStorage.getItem(KEY) ?? sessionStorage.getItem(KEY);
  } catch {
    return null;
  }
}

function store(id) {
  try {
    if (id) localStorage.setItem(KEY, id);
    else localStorage.removeItem(KEY);
    sessionStorage.removeItem(KEY);
  } catch {
    /* 无痕模式等：只是不记住选择 */
  }
}

/**
 * 选中的电脑：记住的那台还在列表里就一直用它（短暂离线也不换，离线时页面显示离线，回来了接着用，
 * 不在几台电脑之间跳来跳去），否则用入口的默认电脑，再否则第一台在线的。
 */
export function pickSelected(items, def, want) {
  const online = items.filter((d) => d.online);
  if (want && items.some((d) => d.id === want)) return want;
  if (def && items.some((d) => d.id === def)) return def;
  return online[0]?.id ?? items[0]?.id ?? null;
}

// 网页的“只看这台电脑”：记在这个浏览器里（公司电脑上开着，家里的手机照常看到全部）。
const PIN_KEY = consoleKey('looklook.only-device');
function readPin() {
  try {
    return localStorage.getItem(PIN_KEY);
  } catch {
    return null;
  }
}
function writePin(id) {
  try {
    if (id) localStorage.setItem(PIN_KEY, id);
    else localStorage.removeItem(PIN_KEY);
  } catch {
    /* 无痕模式：不记住 */
  }
}

const LOCAL_DEVICES_KEY = consoleKey('looklook.rtc-devices');
function readLocalDevices() {
  try {
    const v = JSON.parse(localStorage.getItem(LOCAL_DEVICES_KEY) || 'null');
    return v && Array.isArray(v.items) ? v : null;
  } catch {
    return null;
  }
}
function writeLocalDevices(d) {
  try {
    if (d) localStorage.setItem(LOCAL_DEVICES_KEY, JSON.stringify(d));
    else localStorage.removeItem(LOCAL_DEVICES_KEY);
  } catch {
    /* 无痕模式等：忽略 */
  }
}

/**
 * 登录后加载并定时刷新设备列表（`remote` 为假时什么也不做）。
 * `ownId`：本机 App 从本机 `/api/status` 拿到的本机设备 id（设备列表尚未返回时也知道本机是谁）。
 * `onSelect`：切换电脑后调用（刷新客户端状态）。
 */
export function useDeviceState(remote, ownId = null, onSelect) {
  // null = 还没加载；远程打开用 snapshot.js，本机 App 用上次缓存的列表，不等平台返回就能按 127.0.0.1 直连显示本机会话
  const [list, setList] = useState(() => {
    const cached = rtcMode ? snapDevices() : readLocalDevices();
    return cached && { ...cached, items: cached.items.filter((d) => !d.shared) };
  });
  // An explicit choice in the native picker takes precedence on this
  // launch. Leave the user's previously saved single-computer pin alone.
  const [requested] = useState(()=>consoleHost.remoteLogin && rtcMode && new URLSearchParams(location.search).get('d'));
  const [want, setWant] = useState(stored);
  const [scopeWant, setScopeWant] = useState(() => {
    try { return readStoredScope(localStorage); } catch { return 'all'; }
  });
  const [temporary, setTemporary] = useState(null);
  const [pin, setPin] = useState(() => {
    const pin=rtcMode ? readPin() : null;
    return requested && requested!==pin ? null : pin;
  });
  // 一次没拿到（网络抖动、中转重启）时保留上一次的列表：清空会让页面在“单台/多台”之间来回切换，
  // 整个页面重新挂载，打开着的终端小窗也就没了。只有第一次拿不到时才当作没有设备。
  const generation = useRef(0);
  const load = useCallback(
    () => {
      const current = ++generation.current;
      return fetchDevices().then((d) => {
        if (generation.current !== current) return;
        if (d) {
          rememberDevices(d);
          if (!rtcMode) writeLocalDevices(d);
        }
        setList((prev) => d ?? prev ?? { items: [], default: null, max: null });
      });
    },
    [],
  );
  useEffect(() => {
    if (!remote) return undefined;
    load();
    const id = setInterval(load, 15000);
    window.addEventListener('focus', load);
    // 后台问到的共享电脑有变化（api.js refreshShared）
    window.addEventListener(SHARED_DEVICES_EVENT, load);
    return () => {
      clearInterval(id);
      window.removeEventListener('focus', load);
      window.removeEventListener(SHARED_DEVICES_EVENT, load);
    };
  }, [remote, load]);
  if (!remote) {
    if (!rtcMode) writeLocalDevices(null);
    configureDevices({ multi: false, def: null });
    return NONE;
  }
  const def = list?.default ?? ownId ?? null;
  if (!list) {
    configureDevices({ multi: false, def });
    // 本机 App 不阻塞首屏：在平台设备列表返回前先直接渲染本机 127.0.0.1 会话
    return rtcMode ? { ...NONE, ready: false } : { ...NONE, ready: true, resolving: true, def };
  }
  // 只看本机（本机 App，客户端 /api/rtc/local-only）：列表为空，界面按单台电脑显示，所有请求都在本机处理。
  // 网页（WebRTC）里是“只看这台电脑”：只留当前选中的那台，界面按单台显示，请求仍然指定发给它。
  const setLocalOnly = async (on, current) => {
    if (rtcMode) {
      writePin(on ? current : null);
      setPin(on ? current : null);
      return;
    }
    await localApi.put('/rtc/local-only', { on });
    store(null);
    setWant(null);
    setTemporary(null);
    await load();
    onSelect?.();
  };
  if (list.localOnly) {
    configureDevices({ multi: false, def });
    return { ...NONE, localOnly: true, canLocalOnly: true, setLocalOnly, def, scope: def ?? 'all', reload: load };
  }
  const pinned = pin && list.items.find((d) => d.id === pin);
  if (pinned) {
    // 只有一台，但不一定是入口的默认电脑：路由仍按多台处理，请求都带上它
    configureDevices({ multi: true, selected: pinned.id, def: pinned.id, devices: [pinned] });
    return { ...NONE, localOnly: true, canLocalOnly: true, setLocalOnly, pinned: pinned.id, items: [pinned], def: pinned.id, selected: pinned.id, scope: pinned.id, byId: (id) => (id === pinned.id ? pinned : null), reload: load };
  }
  const items = list.items;
  const multi = items.length > 1;
  const scope = resolveDeviceScope({ multi, localOnly: false, pinned: null, def, items, want: scopeWant });
  const preferred = scope === 'all' ? want : scope;
  const selected = multi ? pickSelected(items, def, temporary ?? preferred) : null;
  // 在渲染时同步给 api.js（幂等），子组件的请求从第一次渲染起就带上正确的设备
  configureDevices({ multi, selected, def, devices: items });
  // remember 为假：只是这次临时换过去（选中的那台连不上），不改记住的选择
  const select = (id, remember = true, syncScope = scope !== 'all') => {
    setTemporary(remember ? null : id);
    if (remember) {
      store(id);
      setWant(id);
      if (syncScope) persistScope(id);
    }
    configureDevices({ multi, selected: pickSelected(items, def, id), def, devices: items });
    onSelect?.();
  };
  const persistScope = (id) => {
    try { writeStoredScope(localStorage, id); } catch { /* storage unavailable */ }
    setScopeWant(id);
  };
  const setScope = (next) => {
    if (!next || next === 'all' || !items.some((d) => d.id === next)) {
      persistScope('all');
      return;
    }
    select(next, true, true);
  };
  // 本机 App（客户端会回 local_only）和网页（WebRTC）都能只看一台；局域网打开时没有其他电脑
  const canLocalOnly = list.localOnly === false || (rtcMode && multi);
  return { ready: true, multi, localOnly: false, canLocalOnly, setLocalOnly, items, def, selected, scope, setScope, max: list.max, select, byId: (id) => items.find((d) => d.id === id) ?? null, reload: load };
}

export function DevicesProvider({ value, children }) {
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

const OS = { linux: 'Linux', windows: 'Windows', macos: 'macOS', darwin: 'macOS' };
export function osLabel(os) {
  return OS[(os || '').toLowerCase()] ?? os ?? '';
}

export function deviceName(t, d) {
  return d?.name || t('devices.unnamed');
}

/**
 * 顶栏的电脑切换（多台电脑时在所有页面显示）：一个写着当前电脑名的按钮，点开是电脑列表。
 * - 按电脑的页面（本机网页、系统、设置）：选一台就切换到那台；
 * - 终端页（合并显示所有电脑）：按钮写“N 台电脑”，点一台跳到它的终端分组。
 * 第一次看到时在按钮下面提示一次“在这里切换电脑”，免得用户不知道有这个入口。
 * `helpUrl`：多台电脑的说明（看看网页的常见问题）。
 * `side`：侧栏“工具”上方的整行样式，表示下面的工具作用在哪台电脑上。
 */
export function DeviceSwitcher({ perDevice, helpUrl, side = false, value, onSelect }) {
  const d = useDevices();
  const space = useSpace();
  const cloudNodes = space.nodes ?? [];
  // 单人单机且没有组织共享云机时完全隐藏（0 噪音）
  if (!d.multi && !d.localOnly && cloudNodes.length === 0) return null;
  if (d.localOnly && cloudNodes.length === 0) return <LocalOnlySwitcher side={side} />;
  return <MultiDeviceSwitcher perDevice={perDevice} helpUrl={helpUrl} side={side} value={value} onSelect={onSelect} cloudNodes={cloudNodes} />;
}

function MultiDeviceSwitcher({ perDevice, helpUrl, side = false, value, onSelect, cloudNodes = [] }) {
  const { t } = useTranslation();
  const { navigate } = useRouter();
  const d = useDevices();
  const space = useSpace();
  const links = useLinks();
  const [open, setOpen] = useState(false);
  const ref = useRef(null);
  // 侧栏里的按钮本身写着“工具作用于这台电脑”，不再弹提示（免得盖住下面的工具）
  const [tip, dismissTip] = useTip('devices.switch', d.multi && !side);
  useEffect(() => {
    if (!open) return undefined;
    const close = (e) => {
      if (e.type === 'keydown' ? e.key === 'Escape' : !ref.current?.contains(e.target)) setOpen(false);
    };
    document.addEventListener('pointerdown', close);
    document.addEventListener('keydown', close);
    return () => {
      document.removeEventListener('pointerdown', close);
      document.removeEventListener('keydown', close);
    };
  }, [open]);
  const selectedId = value !== undefined ? value : d.selected;
  const current = d.byId(selectedId) ?? d.items[0] ?? null;
  // 合并组织共享云机（☁️ 共享云机）与个人独享机（💻 我的电脑）
  const ownDevices = d.items.filter((x) => x.access_mode !== 'shared' && !x.shared);
  const sharedById = new Map();
  for (const x of d.items) {
    if (x.access_mode === 'shared' || x.shared) sharedById.set(x.id, x);
  }
  for (const n of cloudNodes) {
    const id = n.public_id || n.id;
    if (id && !sharedById.has(id)) {
      sharedById.set(id, { ...n, id, access_mode: 'shared', shared: true, cloudNode: true });
    }
  }
  const sharedDevices = [...sharedById.values()];
  const totalCount = ownDevices.length + sharedDevices.length;
  const online = [...ownDevices, ...sharedDevices].filter((x) => x.online).length;
  const toggle = () => {
    dismissTip();
    setOpen((o) => !o);
  };
  const pick = (x) => {
    setOpen(false);
    if (x.cloudNode && !d.byId(x.id)) {
      const slug = space.currentOrg?.slug;
      const hostUrl = x.org_host_url || (slug && location.hostname ? `https://org--${slug}.${location.hostname.replace(/^[^.]+\./, '')}` : '');
      if (hostUrl) window.open(hostUrl, '_blank', 'noopener,noreferrer');
      else navigate('/space?tab=nodes');
      return;
    }
    if (perDevice) {
      if (x.id !== selectedId) (onSelect ?? d.select)(x.id);
      return;
    }
    document.getElementById(`device-${x.id}`)?.scrollIntoView({ behavior: 'smooth', block: 'start' });
  };
  return (
    <div className={`device-switch${side ? ' device-switch-side' : ''}`} ref={ref}>
      <button type="button" className="device-pill" aria-haspopup="menu" aria-expanded={open} onClick={toggle} title={t(perDevice ? 'devices.switch_hint' : 'devices.list_hint')}>
        {perDevice ? (
          <>
            <DeviceAvatar device={current} size={side ? 24 : 20} dot links={links} />
            {side ? (
              <span className="device-pill-text">
                <span className="ellipsis">{deviceName(t, current)}</span>
                <span className="small muted ellipsis">{t('devices.tools_on')}</span>
              </span>
            ) : (
              <span className="ellipsis">{deviceName(t, current)}</span>
            )}
          </>
        ) : (
          <span className="ellipsis">
            <Monitor size={16} aria-hidden="true" />
            {online}/{totalCount}
            <span className="pill-word"> {t('devices.online')}</span>
          </span>
        )}
        <ChevronDown size={15} aria-hidden="true" className="device-chev" />
      </button>
      {tip && !open && (
        <div className="device-tip" role="note">
          <span>{t(perDevice ? 'devices.tip_switch' : 'devices.tip_list', { count: d.items.length })}</span>
          <button type="button" className="btn btn-plain btn-icon" onClick={dismissTip} aria-label={t('action.close')}>
            <X size={14} />
          </button>
        </div>
      )}
      {open && (
        <div className="device-menu" role="menu" aria-label={t('devices.switch')}>
          <div className="device-menu-head">
            <b>{t(perDevice ? 'devices.switch' : 'devices.mine')}</b>
            <span className="small muted">{t(perDevice ? 'devices.switch_hint' : 'devices.list_hint')}</span>
          </div>
          {sharedDevices.length > 0 && (
            <div className="device-menu-group" aria-hidden="true">
              <Cloud size={12} /> {t('devices.group_shared')}
            </div>
          )}
          {sharedDevices.map((x) => {
            const selected = perDevice && x.id === selectedId;
            return (
              <button
                key={`shared-${x.id}`}
                type="button"
                role={perDevice ? 'menuitemradio' : 'menuitem'}
                aria-checked={perDevice ? selected : undefined}
                className={`device-item ${selected ? 'selected' : ''}`}
                disabled={perDevice && !x.online && !x.cloudNode}
                onClick={() => pick(x)}
              >
                <DeviceAvatar device={x} size={26} dot links={links} />
                <span className="device-item-text">
                  <span className="ellipsis">☁️ {deviceName(t, x)}</span>
                  <span className="small muted">
                    {[
                      osLabel(x.os),
                      x.isolation_mode === 'docker' ? t('space.iso_docker') : null,
                      x.draining ? t('space.node_update_idle') : null,
                      x.via_name ? t('shared.via_short', { name: x.via_name }) : !x.online ? t('devices.offline') : t('devices.online'),
                    ]
                      .filter(Boolean)
                      .join(' · ')}
                  </span>
                </span>
                {x.cloudNode && !d.byId(x.id) ? <ExternalLink size={14} aria-hidden="true" /> : selected ? <Check size={16} aria-hidden="true" /> : <span className="device-check-gap" aria-hidden="true" />}
              </button>
            );
          })}
          {ownDevices.length > 0 && sharedDevices.length > 0 && (
            <div className="device-menu-group" aria-hidden="true">
              <Laptop size={12} /> {t('devices.group_exclusive')}
            </div>
          )}
          {ownDevices.map((x) => {
            const selected = perDevice && x.id === selectedId;
            return (
              <button
                key={x.id}
                type="button"
                role={perDevice ? 'menuitemradio' : 'menuitem'}
                aria-checked={perDevice ? selected : undefined}
                className={`device-item ${selected ? 'selected' : ''}`}
                disabled={perDevice && !x.online}
                onClick={() => pick(x)}
              >
                <DeviceAvatar device={x} size={26} dot links={links} />
                <span className="device-item-text">
                  <span className="ellipsis">{sharedDevices.length > 0 ? `💻 ${deviceName(t, x)}` : deviceName(t, x)}</span>
                  <span className="small muted">
                    {[osLabel(x.os), linkLabel(t, x, links), x.id === d.def ? t('devices.default') : null].filter(Boolean).join(' · ')}
                  </span>
                  {x.online && !(!rtcMode && x.id === d.def) && <PathLine device={x.id} />}
                </span>
                {x.online && <PathDot device={x.id} self={!rtcMode && x.id === d.def} />}
                {selected ? <Check size={16} aria-hidden="true" /> : <span className="device-check-gap" aria-hidden="true" />}
              </button>
            );
          })}
          {d.canLocalOnly && <LocalOnlyToggle />}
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
          {helpUrl && (
            <a className="device-menu-foot small" href={helpUrl} target="_blank" rel="noopener noreferrer">
              <HelpCircle size={14} aria-hidden="true" />
              {t('devices.help')}
            </a>
          )}
        </div>
      )}
    </div>
  );
}

/** 电脑菜单底部的“只看本机”开关（本机 App）。 */
export function LocalOnlyToggle({ menu = true }) {
  const { t } = useTranslation();
  const d = useDevices();
  const toast = useToast();
  const { busy, error, run } = useAction();
  const web = Boolean(d.pinned) || rtcMode;
  const label = t(web ? 'devices.only_this' : 'devices.local_only');
  const set = async (on) => {
    const r = await run(() => d.setLocalOnly(on, d.selected).then(() => true));
    if (r) toast(t(on ? (web ? 'devices.only_this_on' : 'devices.local_only_on') : 'devices.local_only_off'));
  };
  return (
    <div className={menu ? 'device-local-only' : undefined}>
      <Row label={label} hint={t(web ? (d.localOnly ? 'devices.only_this_hint_on' : 'devices.only_this_hint') : d.localOnly ? 'devices.local_only_hint_on' : 'devices.local_only_hint')}>
        <Switch checked={d.localOnly} disabled={busy} onChange={set} label={label} />
      </Row>
      <ErrorNote error={error} />
    </div>
  );
}

/** 只看本机时的电脑按钮：写着“本机 · 只看本机”，点开只有那个开关，随时可以关掉。 */
function LocalOnlySwitcher({ side }) {
  const links = useLinks();
  const { t } = useTranslation();
  const d = useDevices();
  const pinned = d.pinned ? d.byId(d.pinned) : null;
  const [open, setOpen] = useState(false);
  const ref = useRef(null);
  useEffect(() => {
    if (!open) return undefined;
    const close = (e) => {
      if (e.type === 'keydown' ? e.key === 'Escape' : !ref.current?.contains(e.target)) setOpen(false);
    };
    document.addEventListener('pointerdown', close);
    document.addEventListener('keydown', close);
    return () => {
      document.removeEventListener('pointerdown', close);
      document.removeEventListener('keydown', close);
    };
  }, [open]);
  return (
    <div className={`device-switch${side ? ' device-switch-side' : ''}`} ref={ref}>
      <button type="button" className="device-pill" aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen((o) => !o)} title={t(pinned ? 'devices.only_this_hint_on' : 'devices.local_only_hint_on')}>
        {pinned ? <DeviceAvatar device={pinned} size={side ? 24 : 20} dot links={links} /> : <Monitor size={side ? 20 : 16} aria-hidden="true" />}
        {side ? (
          <span className="device-pill-text">
            <span className="ellipsis">{pinned ? deviceName(t, pinned) : t('devices.this_computer')}</span>
            <span className="small muted ellipsis">{t(pinned ? 'devices.only_this_short' : 'devices.local_only')}</span>
          </span>
        ) : (
          <span className="ellipsis">{pinned ? deviceName(t, pinned) : t('devices.local_only')}</span>
        )}
        {pinned && <PathDot device={pinned.id} />}
        <ChevronDown size={15} aria-hidden="true" className="device-chev" />
      </button>
      {open && (
        <div className="device-menu" role="menu" aria-label={t('devices.local_only')}>
          <LocalOnlyToggle />
        </div>
      )}
    </div>
  );
}

/**
 * 给电脑改名（远程打开、多台电脑时在终端页每台电脑的标题旁）：请求发给那台电脑，由它保存到本机设置并立即同步到平台。
 * 远程入口的电脑列表由平台下发，稍等一下再刷新。`onDone(name)` 在保存成功后调用。
 */
export function RenameDeviceDialog({ device, onClose, onDone }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [name, setName] = useState(device.name || '');
  const { busy, error, run } = useAction();
  const submit = async (e) => {
    e.preventDefault();
    const r = await run(() => deviceApi(device.id).put('/device/name', { name: name.trim() }));
    if (r) {
      toast(t('devices.renamed'));
      onDone?.(r.name);
    }
  };
  return (
    <Modal open onClose={onClose} title={t('devices.rename_title')}>
      <form onSubmit={submit}>
        <Field label={t('settings.device_name')} hint={t('devices.rename_hint')}>
          <input value={name} onChange={(e) => setName(e.target.value)} maxLength={64} autoFocus placeholder={t('devices.name_placeholder')} />
        </Field>
        <ErrorNote error={error} />
        <div className="modal-actions">
          <Button variant="ghost" onClick={onClose}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" busy={busy}>
            {t('action.save')}
          </Button>
        </div>
      </form>
    </Modal>
  );
}
