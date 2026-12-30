import { CheckCircle2, Download, File as FileIcon, FileArchive, FolderOpen, Search, Trash2, X } from 'lucide-react';
import { createContext, useContext, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { useTranslation } from 'react-i18next';

import { apiFetch, deviceTransport, localApi, rtcMode, selectedDevice, terminalDevice } from './api.js';
import { consoleHost } from './consoleHost.js';
import { DownloadQueue, isActive, safeName } from './downloadQueue.js';
import { errorText } from './i18n.js';
import { isDesktopApp } from './layers.js';
import { Modal, useToast } from './ui.jsx';
import { formatBytes } from './xfer.js';

const desktop = (isDesktopApp || !!consoleHost.desktopDownloads) && !rtcMode;
// Older desktop queues reissue downloads outside the trial listener, where
// signing out or selecting local-only can turn a remote request into a local
// one. Keep remote transfers in the workspace on those versions.
const legacyDesktop = () => desktop && consoleHost.access && !consoleHost.pinnedDownloads;
// Touch, a mobile user agent and Web Share are browser features too. Only
// native hosts own the queue. The RTC workspace can sit inside the app frame.
function mobileHost(win) {
  return typeof win.LookLookNative?.writeDownload === 'function' ||
    typeof win.__TAURI_INTERNALS__?.invoke === 'function';
}
function mobileWindow() {
  if (mobileHost(window)) return window;
  try { return window !== window.top && mobileHost(window.top) ? window.top : null; }
  catch { return null; }
}
const appWindow = mobileWindow();
export const managedDownloads = isDesktopApp || !!consoleHost.desktopDownloads ||
  !!consoleHost.desktopNavigation || !!consoleHost.exportFile || !!appWindow;
const queue = managedDownloads ? new DownloadQueue() : null;
const EVENT = 'll-downloads-changed';
const Context = createContext(null);
const show = () => window.dispatchEvent(new Event(EVENT));

export function clearDownloadSession(device) {
  if (!managedDownloads) return;
  for (const item of queue.items) {
    if (!device || item.device === device) queue.remove(item);
  }
  window.dispatchEvent(new Event('ll-downloads-reset'));
}

export async function startAppDownload(href, { filename, device, ep } = {}) {
  if (!managedDownloads) throw Error('DOWNLOAD_UNAVAILABLE');
  const u = new URL(href, location.href);
  if (u.origin !== location.origin) throw Error('origin');
  const instance = ep?.id || u.pathname.match(/^\/api\/instances\/([^/]+)\//)?.[1];
  const cloud = /^\/(?:_ll\/web|api\/(?:cloud|web\/v1))\//.test(u.pathname);
  const via = u.searchParams.get('__lldev');
  const target = u.searchParams.get('__llshared');
  const dev = cloud ? null : target || via ||
    (device !== undefined ? device : (instance && terminalDevice(instance)) || selectedDevice());
  u.searchParams.delete('__lldev');
  u.searchParams.delete('__llshared');
  const url = u.pathname + u.search;
  const { outer, shared } = via && !cloud ? { outer: via, shared: target } : deviceTransport(dev);
  let item;
  if (desktop && !(outer && legacyDesktop())) {
    item = await localApi.post('/desktop/downloads', { url, filename: filename || undefined, device: outer || undefined, shared: shared || undefined });
  } else {
    // Capture the route now. Changing the selected computer must not retarget a queued file.
    const headers = {};
    if (outer) headers['X-LL-Device'] = outer;
    if (shared) headers['X-Looklook-Shared'] = shared;
    item = queue.add({
      url, filename, device: dev,
      request: signal => cloud
        ? fetch(url, { signal, redirect: 'error', cache: 'no-store' })
        : apiFetch(url, { headers, signal, prio: 'bulk', deadline: 120000 }),
    });
    if (!filename) item.filename = safeName(u.searchParams.get('name') || u.searchParams.get('path') || (url.includes('/fs/zip?') ? 'files.zip' : 'download'));
  }
  show();
  return item;
}

// Locally generated exports have no fetchable server URL.
export function saveExport(blob, name) {
  if (managedDownloads && !desktop) {
    const filename = safeName(name);
    queue.add({ filename, file: new File([blob], filename, { type: blob.type }) });
    show();
    return;
  }
  const a = Object.assign(document.createElement('a'), { href: URL.createObjectURL(blob), download: name });
  document.body.appendChild(a);
  a.click();
  a.remove();
  if (desktop) show();
  setTimeout(() => URL.revokeObjectURL(a.href), 30000);
}

async function saveFile(item) {
  const { file } = item;
  const bridge = appWindow?.LookLookNative;
  if (bridge?.writeDownload && appWindow.LookLookSave) {
    const picker = appWindow.LookLookSave;
    if (picker.onmessage) throw Error('busy');
    const token = await new Promise(resolve => {
      picker.onmessage = event => resolve(event.data);
      picker.postMessage(file.name);
    }).finally(() => { picker.onmessage = null; });
    if (token === 'cancel') return;
    if (!token) throw Error('save');
    let closed = false;
    try {
      for (let offset = 0; offset < file.size; offset += 32768) {
        const bytes = new Uint8Array(await file.slice(offset, offset + 32768).arrayBuffer());
        if (!bridge.writeDownload(token, btoa(String.fromCharCode(...bytes)))) throw Error('save');
      }
      closed = bridge.writeDownload(token, '');
      if (!closed) throw Error('save');
    } finally {
      if (!closed) bridge.writeDownload(token, '');
    }
    return 'done';
  }
  if (navigator.share && navigator.canShare?.({ files: [file] })) {
    await navigator.share({ files: [file] });
    return 'shared';
  }
  if (consoleHost.exportFile) return consoleHost.exportFile(file);
  if (bridge) throw Error('unsupported');
  const a = Object.assign(document.createElement('a'), { href: URL.createObjectURL(file), download: item.filename });
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 30000);
  return 'sent';
}

export function DownloadManagerButton({ rail = false }) {
  const { t } = useTranslation();
  const value = useContext(Context);
  if (!managedDownloads || !value) return null;
  const { count, ready, open } = value;
  const label = [count ? t('dl.active_title', { count }) : t('dl.title'), ready ? t('dl.ready') + ' ' + ready : null].filter(Boolean).join(' · ');
  const icon = <><Download size={rail ? 20 : 18} aria-hidden="true" />{count + ready > 0 && <span className="dl-badge">{count + ready}</span>}</>;
  return (
    <button type="button" className={rail ? 'rail-btn' : 'btn btn-plain spane-gear dl-trigger'} onClick={show} aria-label={label} aria-expanded={open} title={label}>
      {rail ? <><span className="rail-ico">{icon}</span><span className="rail-label">{t('dl.short')}</span></> : icon}
    </button>
  );
}

function DownloadRow({ item, act }) {
  const { t } = useTranslation();
  const { filename, state, total, received, speed, error, native, device, shared } = item;
  const pct = total > 0 ? Math.min(99, Math.floor(received * 100 / total)) : null;
  const zip = item.url?.includes('/fs/zip?');
  const Icon = state === 'done' ? CheckCircle2 : zip || /\.zip$/i.test(filename) ? FileArchive : FileIcon;
  const action = (key, label = key) => (
    <button type="button" className="btn btn-ghost btn-sm" onClick={() => act(key, item)}>{t(`dl.${label}`)}</button>
  );
  const issue = ({
    limit: 'limit', incomplete: 'incomplete', timeout: 'timeout', response: 'response',
  }[error?.message] || (error?.name === 'QuotaExceededError' ? 'storage' : 'network'));
  const problem = desktop && !item.request ? error : error && t(`dl.${issue}`);
  return (
    <li className={'dl-row dl-' + state}>
      <Icon size={20} aria-hidden="true" />
      <div className="dl-info">
        <strong dir="auto">{filename}</strong>
        <div className="dl-detail muted">{[shared || device, new Date(item.started_at).toLocaleString()].filter(Boolean).join(' · ')}</div>
        {state === 'downloading' && <progress max="100" value={pct ?? undefined} aria-label={filename} />}
        <div className="dl-status">
          {zip && !received && state === 'downloading' ? t('fb.zip_wait') : t(`dl.${state}`)}
          {(received > 0 || item.file || state === 'done') && ' · ' + formatBytes(received)}
          {state === 'downloading' && pct != null && ' / ' + formatBytes(total) + ' · ' + pct + '%'}
          {speed > 0 && ' · ' + formatBytes(speed) + '/s'}
        </div>
        {state === 'failed' && problem && <div className="dl-error">{problem}</div>}
        {state === 'done' && item.path && <div className="dl-detail muted" dir="auto">{item.path}</div>}
      </div>
      <div className="dl-actions">
        {isActive(item) && !native && state !== 'saving' && action('cancel')}
        {item.file && state !== 'saving' && action('save', appWindow?.LookLookNative?.writeDownload ? 'save' : 'export')}
        {desktop && !item.request && state === 'done' && <>
          {action('open')}
          <button className="btn btn-plain btn-icon" title={t('dl.reveal')} aria-label={t('dl.reveal')} onClick={() => act('reveal', item)}><FolderOpen size={17} /></button>
        </>}
        {!native && ['failed', 'cancelled'].includes(state) && action('retry')}
        {!isActive(item) && <button className="btn btn-plain btn-icon" title={t('dl.remove')} aria-label={t('dl.remove')} onClick={() => act('remove', item)}><X size={16} /></button>}
      </div>
    </li>
  );
}

export function DownloadManager({ children }) {
  return managedDownloads ? <AppDownloads>{children}</AppDownloads> : children;
}

function AppDownloads({ children }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState('all');
  const [remote, setRemote] = useState([]);
  const [actionError, setActionError] = useState(null);
  const [failure, setFailure] = useState(null);
  const [refresh, setRefresh] = useState(0);
  const local = useSyncExternalStore(queue.subscribe, queue.snapshot);
  const items = !desktop ? local : local.length ? [...remote, ...local].sort((a, b) => b.started_at - a.started_at) : remote;
  const count = items.filter(isActive).length;
  const ready = items.filter(x => x.state === 'ready').length;
  const pending = useRef(new Set());
  useEffect(() => {
    const onOpen = () => { setActionError(null); setQuery(''); setFilter('all'); setOpen(true); setRefresh(n => n + 1); };
    const reset = () => { setRemote([]); setQuery(''); setOpen(false); setRefresh(n => n + 1); };
    const leave = e => {
      if (!e.persisted) for (const item of queue.items) queue.remove(item);
    };
    const link = e => {
      const a = e.target.closest?.('a[download]');
      if (!a || a.hasAttribute('data-managed-download') || e.defaultPrevented) return;
      const u = new URL(a.href, location.href);
      if (u.origin !== location.origin) return;
      const localFile = /^\/api\/(?:fs\/(?:zip|download)|instances\/[^/]+\/(?:download|chat\/(?:artifact|file))|diag\/bundle\.txt)$/.test(u.pathname);
      const cloudFile = /^\/(?:api\/(?:cloud|web\/v1)|_ll\/web(?:\/space)?)\/orgs\/[^/]+\/(?:blobs|files)\/[a-f0-9]{64}$/.test(u.pathname);
      if (!localFile && !cloudFile) return;
      e.preventDefault();
      startAppDownload(a.href, { filename: a.download }).catch(e => toast(errorText(t, e), 'error'));
    };
    // Window capture precedes the legacy RTC iframe fallback on document.
    window.addEventListener('click', link, true);
    window.addEventListener(EVENT, onOpen);
    window.addEventListener('ll-downloads-reset', reset);
    window.addEventListener('pagehide', leave);
    return () => {
      window.removeEventListener('click', link, true);
      window.removeEventListener(EVENT, onOpen);
      window.removeEventListener('ll-downloads-reset', reset);
      window.removeEventListener('pagehide', leave);
    };
  }, [toast, t]);
  useEffect(() => {
    if (!desktop) return;
    let dead = false, timer;
    async function poll() {
      try {
        const r = await localApi.get('/desktop/downloads');
        if (dead) return;
        if (consoleHost.access) consoleHost.pinnedDownloads = r.pinned_device_downloads === true;
        setRemote(r.items);
        setFailure(null);
      } catch (e) {
        if (!dead) setFailure(e);
      }
      if (!dead && (count || open)) timer = setTimeout(poll, count ? 600 : 2500);
    }
    poll();
    return () => { dead = true; clearTimeout(timer); };
  }, [count, open, refresh]);
  async function act(op, item) {
    const id = item?.id || 'clear';
    if (pending.current.has(id)) return;
    pending.current.add(id);
    setActionError(null);
    try {
      if (desktop && !item?.request) {
        if (op === 'retry' && legacyDesktop() && (item.device || item.shared)) {
          setActionError(t('dl.reselect_device'));
          return;
        }
        const path = '/desktop/downloads/' + id;
        if (op === 'remove') await localApi.del(path);
        else await localApi.post(item ? path + '/' + op : path);
        setRefresh(n => n + 1);
      } else if (op === 'save') {
        const previous = item.state;
        item.state = 'saving';
        queue.notify();
        try {
          item.state = await saveFile(item) || previous;
        } catch (e) {
          item.state = previous;
          if (e.name !== 'AbortError') setActionError(t(e.message === 'unsupported' ? 'dl.unsupported' : 'dl.save_error'));
        } finally { queue.notify(); }
      } else if (op === 'clear') {
        for (const x of items) if (x.state === 'done') queue.remove(x);
      } else queue[op](item);
    } catch (e) { setActionError(errorText(t, e)); }
    finally { pending.current.delete(id); }
  }
  const matches = !open ? [] : items.filter(x => (x.filename + ' ' + (x.shared || x.device || '')).toLowerCase().includes(query.trim().toLowerCase()));
  const groups = {
    all: matches, active: matches.filter(isActive),
    ...(!desktop || local.length || filter === 'ready' ? { ready: matches.filter(x => x.state === 'ready') } : {}),
    finished: matches.filter(x => ['done', 'sent', 'shared'].includes(x.state)),
    issues: matches.filter(x => ['failed', 'cancelled'].includes(x.state)),
  };
  const visible = groups[filter];
  return (
    <Context.Provider value={{ count, ready, open }}>
      {children}
      <Modal open={open} title={t('dl.title')} showClose className="dl-manager" onClose={() => setOpen(false)}>
        <label className="dl-search"><Search size={16} /><input type="search" value={query} onChange={e => setQuery(e.target.value)} placeholder={t('dl.search')} aria-label={t('dl.search')} /></label>
        <div className="dl-tabs">
          {Object.entries(groups).map(([key, rows]) => <button type="button" key={key} aria-pressed={filter === key} onClick={() => setFilter(key)}>{t(`dl.${key}`)} {rows.length}</button>)}
        </div>
        {actionError && <div role="alert" className="dl-error">{actionError}</div>}
        {failure && <div role="alert" className="dl-error">{errorText(t, failure)} <button className="btn btn-ghost" onClick={() => setRefresh(n => n + 1)}>{t('action.refresh')}</button></div>}
        <ul className="dl-list" key={filter}>
          {visible.map(item => <DownloadRow key={item.id} item={item} act={act} />)}
          {!visible.length && !failure && <li className="dl-empty muted"><Download size={28} />{t(items.length ? 'dl.no_match' : 'dl.empty')}</li>}
        </ul>
        <div className="dl-footer muted">
          <span role="status">{t(desktop && !local.length ? 'dl.desktop_hint' : 'dl.mobile_hint')}</span>
          {items.some(x => x.state === 'done') && <button type="button" className="btn btn-plain btn-sm" onClick={() => act('clear')}><Trash2 size={14} />{t('dl.clear')}</button>}
        </div>
      </Modal>
    </Context.Provider>
  );
}
