import { consoleHost, consoleKey } from '../shared/consoleHost.js';
import { useStatus } from '../App.jsx';
import { useMe } from '../shared/me.jsx';
// 文件浏览：终端页的“文件”标签（传 id：从终端的当前目录开始）和管理台的“文件”页（不传 id：由文件页指定起点）。
// 浏览这台电脑上的文件，预览代码和文字（CodeMirror，CodeView.jsx）、图片（点开看大图）、音视频（Vidstack，MediaPlayer.jsx）、Markdown
// 和办公文件（PDF、Word、Excel、PowerPoint、CSV，含旧版 doc / xls / ppt，OfficePreview.jsx），下载、把路径填进终端 / 对话输入框；新建文件夹、重命名、删除、上传（拖进列表也行）。
// 和会话联动（docs/FILES_LINKAGE_2026-11-07.md）：每个会话的文件标签记住看到哪（文件夹、打开的文件、隐藏文件开关），
// 会话里 Git 改过的文件标出来，对话里点开的文件能“在文件中显示”，文件夹上能直接开新会话。
// 终端标签的浏览、预览、下载挂在 /api/instances/{id}/… 下面，多台电脑时按终端路由到它所在的电脑（服务端 edge/route.rs）；
// “文件”页与文件管理用 /api/fs/…，多台电脑时发给选中的那台（X-LL-Device）。
import { ArrowUp, ArrowUpDown, BookOpen, ChevronDown, ChevronLeft, ChevronRight, ChevronUp, ClipboardPaste, Clock, Copy, CopyPlus, Download, Eye, EyeOff, File, FileArchive, FileAudio, FileCode, FileSpreadsheet, FileText, FileVideo, Folder, FilePlus, FolderInput, FolderUp, FolderPlus, Home, LayoutGrid, List as ListIcon, Image as ImageIcon, Link2, LocateFixed, MessageSquarePlus, MessagesSquare, PenLine, RefreshCw, Scissors, Search, Star, TextCursorInput, Trash2, Upload, X, Zap } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { useTranslation } from 'react-i18next';

import { deviceApi, deviceUrlWith, fetchRaw, plainLinksWork, rtcMode, saveViaFrame, selectedDevice, terminalDevice } from '../shared/api.js';
import { connManaged, isOnline, useDeviceConn } from '../shared/conn.js';
import { errorText } from '../shared/i18n.js';
import { relativeTime } from '../shared/time.js';
import { useContextMenu } from '../shared/ContextMenu.jsx';
import { Button, ErrorNote, Field, Modal, useConfirm, useToast } from '../shared/ui.jsx';
import { droppedFiles, pickedFiles, prepareUpload } from '../files/folderUpload.js';
import { dirUploadStore } from '../shared/uploader.js';
import { touchUi, useLayer } from '../shared/layers.js';
import { managedDownloads, startAppDownload } from '../shared/DownloadManager.jsx';
import { sendToChat } from '../shared/chatInsert.js';
import { sessionMode, sessionTitle, useSessions } from '../shared/sessions.jsx';
import { formatBytes, quotePath } from '../shared/xfer.js';

import { AUDIO, IMAGE, mediaSrc, Preview, VIDEO } from '../files/Preview.jsx';
import { Thumb } from '../files/thumbs.jsx';
import { receiveZip, searchRoots, ZIP_MEMORY_LIMIT, ZipMemoryLimitError } from '../files/transfers.js';
import { openViewTab, sizeable, SizeButtons, sizeKey, useFullHost } from '../files/viewSize.jsx';

export { AUDIO, mediaSrc, Preview, VIDEO };
const ACTIVE = ['queued', 'uploading', 'retrying'];

/** 终端标签（id）或“文件”页（无 id）用的接口地址。 */
export function endpoints(id) {
  const q = (path) => `?path=${encodeURIComponent(path)}`;
  return id
    ? { id, list: (path, hidden) => `/instances/${id}/fs${q(path)}&hidden=${hidden ? 1 : 0}`, preview: (p) => `/instances/${id}/preview${q(p)}`, download: (p) => `/instances/${id}/download${q(p)}`, plain: true }
    : { list: (path, hidden) => `/fs/list${q(path)}&files=1&hidden=${hidden ? 1 : 0}`, preview: (p) => `/fs/preview${q(p)}`, download: (p) => `/fs/download${q(p)}`, plain: plainLinksWork() };
}

/** 面包屑：`/a/b` → [/, /a, /a/b]；`C:\a\b` → [C:\, C:\a, C:\a\b]。 */
export function crumbs(path, sep) {
  if (!path) return [];
  const win = sep === '\\';
  const parts = path.split(win ? /[\\/]/ : '/').filter(Boolean);
  const out = [];
  let acc = win ? '' : '/';
  if (!win) out.push({ name: '/', path: '/' });
  parts.forEach((p, i) => {
    acc = win ? (i === 0 ? `${p}\\` : `${acc}${acc.endsWith('\\') ? '' : '\\'}${p}`) : `${acc}${acc.endsWith('/') ? '' : '/'}${p}`;
    out.push({ name: p, path: acc });
  });
  return out;
}

const join = (dir, name, sep) => (dir.endsWith(sep) ? `${dir}${name}` : `${dir}${sep}${name}`);
// A list reply can arrive after the preview has confirmed a newer write.
// Merge only observations made during this request, keyed by full path.
// Files can be restored with older timestamps, so never sort by mtime here.
function withObservedMetadata(data, observations) {
  if (!observations.size || !data?.path || !data.entries?.length) return data;
  const sep = data.os === 'windows' ? '\\' : '/';
  const entries = data.entries.map(entry => {
    const observed = !entry.is_dir && observations.get(join(data.path, entry.name, sep));
    return observed ? { ...entry, ...observed } : entry;
  });
  return { ...data, entries };
}

/** 文件所在的文件夹：`/a/b.txt` → `/a`，`C:\\a\\b.txt` → `C:\\a`，`/b.txt` → `/` */
export function parentDir(path) {
  const sep = !path.includes('/') && path.includes('\\') ? '\\' : '/';
  const i = path.lastIndexOf(sep);
  if (i < 0) return '';
  const dir = path.slice(0, i);
  return !dir ? sep : /^[A-Za-z]:$/.test(dir) ? `${dir}\\` : dir;
}

/** 新建文件夹 / 重命名：一个输入框。 */
function NameDialog({ dialog, onClose }) {
  const { t } = useTranslation();
  const [name, setName] = useState(dialog?.initial ?? '');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);
  const input = useRef(null);
  useEffect(() => {
    setName(dialog?.initial ?? '');
    setError(null);
    // 重命名时只选中文件名、不选扩展名
    setTimeout(() => {
      const el = input.current;
      if (!el) return;
      el.focus();
      const dot = dialog?.isDir ? -1 : (dialog?.initial ?? '').lastIndexOf('.');
      el.setSelectionRange(0, dot > 0 ? dot : el.value.length);
    }, 0);
  }, [dialog]);
  if (!dialog) return null;
  const submit = async (e) => {
    e.preventDefault();
    if (!name.trim()) return;
    setBusy(true);
    setError(null);
    try {
      await dialog.run(name.trim());
      onClose();
    } catch (err) {
      setError(err);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Modal open onClose={onClose} title={dialog.title}>
      <form onSubmit={submit}>
        <Field label={t('fb.name')}>
          <input ref={input} value={name} onChange={(e) => setName(e.target.value)} maxLength={255} autoComplete="off" spellCheck={false} />
        </Field>
        <ErrorNote error={error} />
        <div className="modal-actions">
          <Button type="button" variant="ghost" onClick={onClose}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" busy={busy} disabled={!name.trim() || name.trim() === dialog.initial}>
            {dialog.confirm}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

// ---------------- 列表：排序、类型图标、时间（docs/CHAT_UX_2026-11-06.md §6） ----------------

const SORT_KEY = consoleKey('ll-fb-sort');
const GRID_KEY = consoleKey('ll-fb-grid');
/** 一次取多少项（很大的文件夹分页） */
const PAGE = 1000;
const WIDTH_KEY = consoleKey('ll-fb-preview-w');
const WEEK_MS = 7 * 86_400_000;
/** 一次最多下载几个文件、一共多大（多了浏览器会卡、也容易被当成恶意连续下载） */
export const BATCH_FILES = 20;
export const BATCH_BYTES = 2 * 1024 ** 3;
const BATCH_GAP_MS = 400;

const readStore = (k, d) => {
  try {
    const v = JSON.parse(localStorage.getItem(k) ?? 'null');
    return v ?? d;
  } catch {
    return d;
  }
};
const writeStore = (k, v) => {
  try {
    localStorage.setItem(k, JSON.stringify(v));
  } catch {
    /* 隐私模式等：不记 */
  }
};

const KINDS = [
  ['image', /\.(png|jpe?g|gif|webp|bmp|ico|avif|svg|heic|tiff?)$/i, ImageIcon],
  ['md', /\.(md|markdown|mdx)$/i, BookOpen],
  ['sheet', /\.(xlsx?|csv|tsv|ods|numbers)$/i, FileSpreadsheet],
  ['doc', /\.(pdf|docx?|odt|rtf|pptx?|key|pages)$/i, FileText],
  ['text', /\.(txt|log|out)$/i, FileText],
  ['archive', /\.(zip|tar|gz|tgz|bz2|xz|7z|rar|zst|dmg|iso|deb|rpm|apk)$/i, FileArchive],
  ['video', /\.(mp4|mov|mkv|webm|avi|m4v)$/i, FileVideo],
  ['audio', /\.(mp3|wav|flac|m4a|ogg|aac|opus)$/i, FileAudio],
  ['code', /\.(js|jsx|ts|tsx|mjs|cjs|rs|go|py|rb|java|kt|swift|c|cc|cpp|h|hpp|cs|php|sh|bash|zsh|ps1|lua|sql|html?|css|scss|vue|svelte|json|ya?ml|toml|ini|xml|lock|env|dockerfile|makefile)$/i, FileCode],
];
/** 文件类型：图标和颜色按它来 */
export function fileKind(name, isDir) {
  if (isDir) return { kind: 'dir', Icon: Folder };
  const hit = KINDS.find(([, re]) => re.test(name) || re.test(`.${name}`));
  return hit ? { kind: hit[0], Icon: hit[2] } : { kind: 'file', Icon: File };
}

/** 排序：文件夹始终在前；名字按自然顺序（a2 在 a10 前面） */
export function sortEntries(entries, { key, dir }) {
  const coll = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
  const val = (e) => (key === 'mtime' ? e.mtime_ms ?? 0 : key === 'size' ? (e.is_dir ? -1 : e.size ?? 0) : 0);
  return [...entries].sort((a, b) => {
    if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1;
    const d = key === 'name' ? coll.compare(a.name, b.name) : val(a) - val(b) || coll.compare(a.name, b.name);
    return d * dir;
  });
}

const pad = (n) => String(n).padStart(2, '0');
/** 修改时间：一周内相对时间，更早写日期（今年的不写年份） */
function fileTime(t, ms, now) {
  if (!ms) return '';
  if (now - ms < WEEK_MS && now >= ms) return relativeTime(t, new Date(ms).toISOString(), now);
  const d = new Date(ms);
  const day = `${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
  return d.getFullYear() === new Date(now).getFullYear() ? `${day} ${pad(d.getHours())}:${pad(d.getMinutes())}` : `${d.getFullYear()}-${day}`;
}
const fullTime = (ms) => (ms ? new Date(ms).toLocaleString() : '');

/** 浏览器下载一个文件：能用普通链接时直接点；远程（WebRTC）经 iframe；多台电脑时取回再存 */
async function saveOne(ep, entry, device, current) {
  const href = `/api${ep.download(entry.path)}`;
  if (rtcMode) return saveViaFrame(href, device);
  if (ep.plain) {
    const a = Object.assign(document.createElement('a'), { href: deviceUrlWith(href, device), download: entry.name });
    document.body.appendChild(a);
    a.click();
    a.remove();
    return;
  }
  const blob = await (await fetchRaw(ep.download(entry.path), { device })).blob();
  if (!current()) return;
  const url = URL.createObjectURL(blob);
  const a = Object.assign(document.createElement('a'), { href: url, download: entry.name });
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 30000);
}

/** 一次下载好几个文件：先查上限，开始时提示，远程取回时报进度 */
function useBatchDownload(ep, device) {
  const { t } = useTranslation();
  const toast = useToast();
  const [busy, setBusy] = useState(null); // { n, total, name }
  const run = async (entries) => {
    // Keep the device that supplied this list for the entire batch. A later
    // selection must not retarget queued requests to another computer.
    const current = consoleHost.downloadLease?.() ?? (() => true);
    const files = entries.filter((e) => !e.is_dir);
    const dirs = entries.length - files.length;
    if (!files.length) {
      toast(t('fb.dl_no_dirs'), 'error');
      return;
    }
    const bytes = files.reduce((n, e) => n + (e.size ?? 0), 0);
    if (!managedDownloads && files.length > BATCH_FILES) {
      toast(t('fb.dl_too_many', { n: BATCH_FILES, count: files.length }), 'error');
      return;
    }
    if (!managedDownloads && bytes > BATCH_BYTES) {
      toast(t('fb.dl_too_big', { size: formatBytes(BATCH_BYTES), total: formatBytes(bytes) }), 'error');
      return;
    }
    if (managedDownloads) {
      let failed = 0;
      setBusy({ n: 1, total: files.length, name: files[0].name });
      for (const file of files) {
        if (!current()) break;
        try { await startAppDownload(`/api${ep.download(file.path)}`, { filename: file.name, device, ep }); }
        catch { failed++; }
      }
      setBusy(null);
      if (dirs) toast(t('fb.dl_skip_dirs', { n: dirs }));
      if (failed) toast(t('fb.dl_failed', { n: failed }), 'error');
      return;
    }
    if (files.length === 1) toast(t('fb.dl_start_one', { name: files[0].name }));
    else toast(t('fb.dl_start', { n: files.length, size: formatBytes(bytes) }) + (dirs ? ` ${t('fb.dl_skip_dirs', { n: dirs })}` : '') + ` ${t('fb.dl_allow_hint')}`);
    let failed = 0;
    for (let i = 0; i < files.length; i += 1) {
      if (!current()) break;
      setBusy({ n: i + 1, total: files.length, name: files[i].name });
      try {
        // eslint-disable-next-line no-await-in-loop -- 一个一个来，浏览器才不会把后面的吞掉
        await saveOne(ep, files[i], device, current);
      } catch {
        failed += 1;
      }
      // eslint-disable-next-line no-await-in-loop
      if (i < files.length - 1) await new Promise((r) => setTimeout(r, BATCH_GAP_MS));
    }
    setBusy(null);
    if (failed) toast(t('fb.dl_failed', { n: failed }), 'error');
  };
  return { run, busy };
}

// ---------------- 打包下载（文件夹、多个文件：电脑端打成一个 zip，/api/fs/zip） ----------------

function saveZip(paths, device, signal, progress, handle) {
  const href = `/api/fs/zip?p=${encodeURIComponent(JSON.stringify(paths))}`;
  if (managedDownloads) {
    return startAppDownload(href, { device });
  }
  if (plainLinksWork()) {
    const a = Object.assign(document.createElement('a'), { href, download: '' });
    document.body.appendChild(a);
    a.click();
    a.remove();
    return Promise.resolve();
  }
  if (rtcMode) {
    saveViaFrame(href, device);
    return Promise.resolve();
  }
  return fetchRaw(href.slice(4), { device, signal }).then(async (res) => {
    const name = /filename\*=UTF-8''([^;]+)/.exec(res.headers.get('content-disposition') ?? '')?.[1];
    const blob = await receiveZip(res, signal, progress, handle);
    if (!blob || signal.aborted) return;
    const download = name ? decodeURIComponent(name) : 'files.zip';
    const url = URL.createObjectURL(blob);
    const a = Object.assign(document.createElement('a'), { href: url, download });
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 30000);
  });
}

// ---------------- 剪贴板：移动 / 复制（选好后去要放的文件夹点“放到这里”；电脑上也是 ⌘X / ⌘C / ⌘V） ----------------
// 跨文件标签、跨“文件”页都有效（同一台电脑），切到别的文件夹也还在，直到放好或取消。

let clip = null; // { op: 'move' | 'copy', items: [{ path, name, is_dir }], device }
const clipSubs = new Set();
const setClip = (v) => {
  clip = v;
  clipSubs.forEach((f) => f());
};
if (consoleHost.base) window.addEventListener('ll-next-viewer',()=>setClip(null));
const subscribeClip = (f) => {
  clipSubs.add(f);
  return () => clipSubs.delete(f);
};
const useClip = () => useSyncExternalStore(subscribeClip, () => clip);

// ---------------- 收藏的文件夹（每台电脑一份，存在这个浏览器里） ----------------

const FAVS_KEY = consoleKey('ll-fb-favs');
const favSubs = new Set();
let favs = readStore(FAVS_KEY, {});
const subscribeFavs = (f) => {
  favSubs.add(f);
  return () => favSubs.delete(f);
};
function useFavs(dev) {
  const me = useMe();
  const {status} = useStatus();
  const device = consoleHost.fileKey?.(me, status, dev) ?? dev;
  const all = useSyncExternalStore(subscribeFavs, () => favs);
  const list = all[device ?? ''] ?? [];
  const toggle = (path) => {
    const has = list.includes(path);
    favs = { ...favs, [device ?? '']: has ? list.filter((x) => x !== path) : [path, ...list].slice(0, 30) };
    writeStore(FAVS_KEY, favs);
    favSubs.forEach((f) => f());
    return !has;
  };
  return { list, has: (p) => list.includes(p), toggle };
}

const DAY_MS = 24 * 3600_000;
const baseName = (p) => p.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || p;
const relDir = (path, root) => {
  const dir = parentDir(path) ?? '';
  if (!root || !dir.startsWith(root)) return dir;
  return dir.slice(root.length).replace(/^[\\/]/, '');
};

/** 在几个文件夹里按名字找（合并、名字开头的在前），给快速访问和“含子文件夹”用。 */
function useDeepSearch(ops, roots, q, hidden, on) {
  const [res, setRes] = useState(null);
  const words = q.trim();
  const key = on && words && roots.length ? JSON.stringify([ops.device, roots.slice(0, 6), words, hidden]) : null;
  useEffect(() => {
    setRes(null);
    if (!key) return undefined;
    let cancel;
    const timer = setTimeout(() => {
      cancel = searchRoots(ops, roots, words, hidden, (result) => setRes({ key, ...result }));
    }, 280);
    return () => {
      clearTimeout(timer);
      cancel?.();
    };
  }, [key]);
  if (!key) return null;
  return res?.key === key ? res : { items: [], loading: true };
}

function searchFailure(t, error) {
  if (error.timedOut) return t('fb.deep_timeout');
  return errorText(t, error.status === 404 ? { code: 'CLIENT_TOO_OLD' } : error);
}

/** 找到的、最近改动的文件：一行（图标、名字、在哪、时间）。 */
function HitRow({ hit, onPick, now, sub }) {
  const { t } = useTranslation();
  const { kind, Icon } = fileKind(hit.name, hit.is_dir);
  return (
    <button type="button" className="fb-hit" onClick={() => onPick(hit)} title={hit.path}>
      <Icon size={18} aria-hidden="true" className={`fb-ico fb-ico-${kind}`} />
      <span className="fb-hit-text">
        <span className="fb-hit-name">{hit.name}</span>
        <span className="fb-hit-where muted mono">{sub ?? relDir(hit.path, hit.root)}</span>
      </span>
      {hit.mtime_ms ? <span className="muted small fb-hit-time">{fileTime(t, hit.mtime_ms, now)}</span> : null}
    </button>
  );
}

/**
 * 快速访问弹窗：项目、收藏、常用位置、最近改动；顶上的搜索框在项目里按名字找。
 * `onGo(dir)` 进文件夹，`onOpen(path)` 去文件所在的文件夹并打开它。
 */
function QuickAccess({ device, ops, onGo, onOpen, active }) {
  const { t } = useTranslation();
  const s = useSessions();
  const fav = useFavs(device);
  const [home, setHome] = useState(null);
  const [recent, setRecent] = useState(null);
  const [q, setQ] = useState('');
  const [allRecent, setAllRecent] = useState(false);
  const projects = useMemo(() => {
    const seen = new Set();
    return (s?.projects ?? [])
      .filter((p) => (!s?.multi || (p.device ?? null) === (device ?? null)) && !p.container && !p.offline && p.workdir && !seen.has(p.workdir) && seen.add(p.workdir))
      .slice(0, 12);
  }, [s?.projects, s?.multi, device]);
  const roots = projects.map((p) => p.workdir);
  useEffect(() => {
    let alive = true;
    ops.get('/fs/list?path=').then((d) => alive && setHome(d), () => {});
    return () => {
      alive = false;
    };
  }, [device]);
  useEffect(() => {
    if (!roots.length) {
      setRecent({ items: [] });
      return undefined;
    }
    let alive = true;
    ops.post('/fs/recent', { roots, since_ms: Date.now() - DAY_MS }).then(
      (r) => alive && setRecent(r),
      (error) => alive && setRecent({ items: [], error }),
    );
    return () => {
      alive = false;
    };
  }, [device, roots.join('\n')]);
  const found = useDeepSearch(ops, roots.length ? roots : home?.home ? [home.home] : [], q, false, active);
  const now = Date.now();
  const sep = home?.os === 'windows' ? '\\' : '/';
  const places = home?.home
    ? [
        { name: t('fb.qa_home'), path: home.home, Icon: Home },
        { name: t('fb.qa_desktop'), path: join(home.home, 'Desktop', sep) },
        { name: t('fb.qa_downloads'), path: join(home.home, 'Downloads', sep) },
        { name: t('fb.qa_documents'), path: join(home.home, 'Documents', sep) },
        ...(home.roots ?? []).map((r) => ({ name: r, path: r })),
      ]
    : [];
  const pick = (h) => (h.is_dir ? onGo(h.path) : onOpen(h.path));
  const items = recent?.items ?? [];
  const shown = allRecent ? items : items.slice(0, 8);
  const project = (root) => projects.find((p) => p.workdir === root)?.name ?? baseName(root ?? '');
  return (
    <div className="fb-qa">
      <label className="fb-qa-search">
        <Search size={16} aria-hidden="true" className="muted" />
        <input type="search" value={q} onChange={(e) => setQ(e.target.value)} placeholder={t(roots.length ? 'fb.qa_search_ph' : 'fb.qa_search_home_ph')} aria-label={t('fb.qa_search')} spellCheck={false} />
      </label>
      {q.trim() ? (
        <section className="fb-qa-sec">
          {found?.loading && <p className="muted small fb-pad" role="status">{t('fb.deep_busy')}</p>}
          {found?.error && <p className="small fb-pad" style={{ color: 'var(--danger)' }}>{searchFailure(t, found.error)}</p>}
          {found?.partial > 0 && <p className="small fb-pad muted">{t('fb.deep_partial', { n: found.partial })}</p>}
          {found && !found.loading && !found.error && !found.partial && !found.items.length && <p className="muted small fb-pad">{t('fb.search_none', { q })}</p>}
          {found?.items.map((h) => <HitRow key={h.path} hit={h} onPick={pick} now={now} sub={`${project(h.root)} · ${relDir(h.path, h.root) || '.'}`} />)}
          {found?.truncated && <p className="muted small fb-pad">{t('fb.deep_more')}</p>}
        </section>
      ) : (
        <>
          {projects.length > 0 && (
            <section className="fb-qa-sec">
              <h3>
                <Zap size={14} aria-hidden="true" />
                {t('fb.qa_projects')}
              </h3>
              <div className="fb-qa-grid">
                {projects.map((p) => (
                  <button key={p.key ?? p.workdir} type="button" className="fb-qa-place" onClick={() => onGo(p.workdir)} title={p.workdir}>
                    <Folder size={17} aria-hidden="true" className="fb-ico fb-ico-dir" />
                    <span className="ellipsis">{p.name || baseName(p.workdir)}</span>
                  </button>
                ))}
              </div>
            </section>
          )}
          {fav.list.length > 0 && (
            <section className="fb-qa-sec">
              <h3>
                <Star size={14} aria-hidden="true" />
                {t('fb.qa_favs')}
              </h3>
              <div className="fb-qa-grid">
                {fav.list.map((p) => (
                  <button key={p} type="button" className="fb-qa-place" onClick={() => onGo(p)} title={p}>
                    <Star size={16} aria-hidden="true" className="fb-ico fb-fav-on" />
                    <span className="ellipsis">{baseName(p)}</span>
                  </button>
                ))}
              </div>
            </section>
          )}
          <section className="fb-qa-sec">
            <h3>
              <Home size={14} aria-hidden="true" />
              {t('fb.qa_places')}
            </h3>
            <div className="fb-qa-grid">
              {places.map(({ name, path, Icon = Folder }) => (
                <button key={path} type="button" className="fb-qa-place" onClick={() => onGo(path)} title={path}>
                  <Icon size={17} aria-hidden="true" className="fb-ico fb-ico-dir" />
                  <span className="ellipsis">{name}</span>
                </button>
              ))}
            </div>
          </section>
          <section className="fb-qa-sec">
            <h3>
              <Clock size={14} aria-hidden="true" />
              {t('fb.qa_recent')}
            </h3>
            {!recent && <p className="muted small fb-pad">{t('fb.deep_busy')}</p>}
            {recent && !items.length && <p className="muted small fb-pad">{t(roots.length ? 'fb.qa_recent_none' : 'fb.qa_recent_noproj')}</p>}
            {shown.map((h) => <HitRow key={h.path} hit={h} onPick={pick} now={now} sub={`${project(h.root)} · ${relDir(h.path, h.root) || '.'}`} />)}
            {items.length > shown.length && (
              <button type="button" className="btn btn-plain fb-qa-more" onClick={() => setAllRecent(true)}>
                {t('fb.qa_more', { n: items.length - shown.length })}
              </button>
            )}
          </section>
        </>
      )}
    </div>
  );
}

/** “发给对话”（“文件”页）：选一个这台电脑上开着的对话会话，把路径填进它的输入框（不发送）。 */
function ChatPick({ device, text, onClose, openSession }) {
  const { t } = useTranslation();
  const s = useSessions();
  const list = (s?.items ?? [])
    .filter((i) => i.running && sessionMode(i) === 'chat' && (!s.multi || (terminalDevice(i.id) ?? null) === (device ?? null)))
    .slice(0, 30);
  return (
    <Modal open onClose={onClose} title={t('fb.to_chat_title')}>
      {list.length === 0 && <p className="muted">{t('fb.to_chat_none')}</p>}
      <div className="fb-chatpick">
        {list.map((i) => (
          <button
            key={i.id}
            type="button"
            className="fb-hit"
            onClick={() => {
              onClose();
              sendToChat(i.id, text);
              openSession(i.id);
            }}
          >
            <MessagesSquare size={17} aria-hidden="true" className="muted" />
            <span className="fb-hit-text">
              <span className="fb-hit-name">{sessionTitle(i) || i.id}</span>
              <span className="fb-hit-where muted mono">{i.workdir}</span>
            </span>
          </button>
        ))}
      </div>
    </Modal>
  );
}

/** 手机上长按一行进入多选（不震动，和终端的长按一样）；之后点一下就是勾选 / 取消。 */
function useLongPress(onLong) {
  const timer = useRef(0);
  const start = useRef(null);
  const fired = useRef(false);
  const cancel = () => {
    clearTimeout(timer.current);
    start.current = null;
  };
  return {
    fired,
    bind: (arg) => ({
      onPointerDown: (e) => {
        if (e.pointerType !== 'touch') return;
        fired.current = false;
        start.current = { x: e.clientX, y: e.clientY };
        clearTimeout(timer.current);
        timer.current = setTimeout(() => {
          fired.current = true;
          start.current = null;
          onLong(arg);
        }, 480);
      },
      onPointerMove: (e) => {
        if (start.current && Math.hypot(e.clientX - start.current.x, e.clientY - start.current.y) > 10) cancel();
      },
      onPointerUp: cancel,
      onPointerCancel: cancel,
      onContextMenu: (e) => {
        if (e.nativeEvent?.pointerType === 'touch' || (!e.nativeEvent?.pointerType && (fired.current || start.current))) e.preventDefault();
      },
    }),
  };
}

// ---------------- 记住看到哪（每个会话的文件标签、每台电脑的“文件”页各记一份） ----------------

const VIEWS_KEY = consoleKey('ll-fb-views');
const VIEWS_MAX = 60;
const views = new Map(Object.entries(readStore(VIEWS_KEY, {})));
/** 文件夹、打开的文件、隐藏文件开关；切标签、切会话、刷新页面后接着看 */
export function useFileViewKey(device, id) {
  const {status} = useStatus();
  const me = useMe();
  const owner = consoleHost.fileKey?.(me, status, device);
  return (owner ? owner + '/' : '') + (id ? `i:${id}` : `fs:${device ?? ''}`);
}
export function readView(key) {
  return views.get(key) ?? null;
}
function writeView(key, v) {
  views.delete(key);
  views.set(key, v);
  // 只留最近的几十个（会话删了也不会一直攒着）
  while (views.size > VIEWS_MAX) views.delete(views.keys().next().value);
  writeStore(VIEWS_KEY, Object.fromEntries(views));
}

// ---------------- Git 改动标记（会话的文件标签：这个仓库里改过的文件、里面有改动的文件夹） ----------------

const GIT_TTL_MS = 10_000;
/** `{ root, files }` → 绝对路径 → 标记（M 改了、A 新加、U 没跟踪、R 改名、! 冲突）；有改动的上级文件夹记 `dir` */
export function gitMarks(st, sep) {
  const out = new Map();
  if (!st?.repo || !st.root) return out;
  for (const f of st.files ?? []) {
    const code = f.conflict ? '!' : f.worktree === '?' ? 'U' : f.worktree !== '.' ? f.worktree : f.index;
    if (code === 'D') continue;
    const rel = sep === '\\' ? f.path.replaceAll('/', '\\') : f.path;
    const abs = join(st.root, rel, sep);
    out.set(abs, code === 'C' ? 'A' : code === 'T' ? 'M' : code);
    for (let d = parentDir(abs); d && d.length > st.root.length && !out.has(d); d = parentDir(d)) out.set(d, 'dir');
  }
  return out;
}

function useGitMarks(id, ops, dir, sep, tick, active) {
  const cache = useRef(null); // { root, st, at }
  const [marks, setMarks] = useState(() => new Map());
  useEffect(() => {
    if (!id || !dir || !active) return undefined;
    const c = cache.current;
    const inside = c?.st?.root && (dir === c.st.root || dir.startsWith(c.st.root + sep));
    if (inside && Date.now() - c.at < GIT_TTL_MS && c.tick === tick) {
      setMarks(gitMarks(c.st, sep));
      return undefined;
    }
    let alive = true;
    ops
      .get(`/instances/${id}/git?path=${encodeURIComponent(dir)}`)
      .then((st) => {
        if (!alive) return;
        cache.current = { st, at: Date.now(), tick };
        setMarks(gitMarks(st, sep));
      })
      .catch(() => alive && setMarks(new Map()));
    return () => {
      alive = false;
    };
  }, [id, dir, tick, active]);
  return marks;
}

/** 可以拖的分隔条：调预览的宽度（记住） */
function Splitter({ box, width, onWidth }) {
  const { t } = useTranslation();
  const start = (e) => {
    e.preventDefault();
    const el = box.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const move = (ev) => {
      const w = Math.round(rect.right - ev.clientX);
      onWidth(Math.min(Math.max(280, w), Math.max(320, rect.width - 260)));
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      document.body.style.cursor = '';
    };
    document.body.style.cursor = 'col-resize';
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };
  return (
    <div
      className="fb-split"
      role="separator"
      aria-orientation="vertical"
      aria-label={t('fb.resize')}
      aria-valuenow={width}
      tabIndex={0}
      onPointerDown={start}
      onKeyDown={(e) => {
        if (e.key === 'ArrowLeft') onWidth(width + 24);
        else if (e.key === 'ArrowRight') onWidth(Math.max(280, width - 24));
      }}
    />
  );
}

/**
 * `id` 终端（不传 = 管理台“文件”页，浏览选中的那台电脑）；`active` 是否可见（不可见时不刷新）；
 * `onInsert(text)` 把路径填进终端或对话输入框（没有时不显示这个按钮），`insertTo`：'chat' | 'term'（按钮上怎么说）；
 * `reveal`（{ path, n }）：打开这个文件所在的文件夹并预览它（对话里点开的文件“在文件中显示”）；
 * `onNewHere(dir)`：在这个文件夹里开新会话（没有时不显示）。
 */
/**
 * `path` / `onPath`：“文件”页把文件夹放在地址里（`?path=`，每进一个文件夹一条历史，返回键逐级退回）；
 * 这时 `path` 为空显示主目录。`openSession`：“文件”页的“发给对话”打开会话用。
 */
export default function FileBrowser({ id, active = true, onInsert, insertTo = 'term', reveal = null, onNewHere, path: routePath, fromPreference = false, onPath, openSession }) {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const device = id ? terminalDevice(id) : selectedDevice();
  const viewKey = useFileViewKey(device, id);
  const saved = useMemo(() => readView(viewKey), [viewKey]);
  const routed = typeof onPath === 'function';
  const [trail, setTrail] = useState(() => [saved?.path ?? '']);
  const path = routed ? routePath ?? '' : trail.at(-1);
  const setPath = routed ? onPath : (next) => {
    setTrail(prev => {
      if (!touchUi || !active) return [next];
      const dir = data?.path ?? prev.at(-1);
      const current = [...prev.slice(0, -1), dir];
      // 面包屑和上一级复用已访问的目录，不能退回刚刚离开的子目录。
      const index = current.lastIndexOf(next);
      return index < 0 ? [...current, next] : current.slice(0, index + 1);
    });
  };
  // 切换标签保留当前位置，清除隐藏目录占用的返回记录。
  useEffect(() => {
    if (!active && !routed) setTrail(prev => prev.slice(-1));
  }, [active, routed]);
  useLayer(active && touchUi && !routed, () => {
    setPending(null);
    setTrail(prev => prev.length > 1 ? prev.slice(0, -1) : prev);
  }, { depth: trail.length - 1 });
  const [quick, setQuick] = useState(false);
  const [hidden, setHidden] = useState(Boolean(saved?.hidden));
  const [tick, setTick] = useState(0);
  const [state, setState] = useState({ loading: true });
  const [open, setOpen] = useState(fromPreference || (routed && (!path || path !== saved?.path)) ? null : saved?.open ?? null);
  const [pending, setPending] = useState(null); // 要打开的文件（“在文件中显示”：等列表到了再开）
  const [dialog, setDialog] = useState(null);
  const [dropping, setDropping] = useState(false);
  const [sort, setSortState] = useState(() => readStore(SORT_KEY, { key: 'name', dir: 1 }));
  const [filter, setFilter] = useState('');
  const [searching, setSearching] = useState(false);
  const [checked, setChecked] = useState(() => new Set());
  // Sizes and timestamps can change while a keyboard selection is active.
  // Keep F2, Delete and range selection bound to the same file after a sort.
  const [cursorPath, setCursorPath] = useState(null);
  const [previewW, setPreviewW] = useState(() => readStore(WIDTH_KEY, 460));
  // 预览的大小（电脑上）：normal 和列表并排 / wide 收起列表 / full 盖住整个页面（docs/FILE_VIEWER_LAYOUT_2026-11-27.md）
  const [pv, setPv] = useState('normal');
  const pvPrev = useRef('normal');
  const pvFull = useFullHost(pv === 'full');
  const pvWrap = useRef(null);
  const [deep, setDeep] = useState(false); // 搜索含子文件夹
  const [chatPick, setChatPick] = useState(null); // 发给对话：要填的文字
  const conn = useDeviceConn(device ?? selectedDevice());
  const offline = connManaged && !isOnline(conn);
  const clipNow = useClip();
  const fav = useFavs(device);
  const fileInput = useRef(null);
  const folderInput = useRef(null);
  const [preparing, setPreparing] = useState(null);
  const canPickFolder = consoleHost.os !== 'android' && typeof HTMLInputElement !== 'undefined' && 'webkitdirectory' in HTMLInputElement.prototype;
  const listRef = useRef(null);
  const mainRef = useRef(null);
  const searchRef = useRef(null);
  const ep = endpoints(id);
  const ops = deviceApi(device ?? undefined);
  const store = dirUploadStore(device);
  const tasks = useSyncExternalStore(store.subscribe, store.getSnapshot);
  const batch = useBatchDownload(ep, device);
  const reload = () => setTick((n) => n + 1);
  const listing = useRef(null);
  const [more, setMore] = useState(false);
  useEffect(() => {
    if (!active) return undefined;
    let alive = true;
    const request = { observations: new Map() };
    listing.current = request;
    setMore(false);
    setState((s) => ({ ...s, loading: true }));
    let unpublish;
    const loaded = (data, fallback = false) => {
      if (!alive) return;
      setState({ data: withObservedMetadata(data, request.observations), fallback });
      request.observations = null;
      if (routed && data?.path && data.exists !== false && !data.denied) {
        unpublish = consoleHost.fileLocation?.(device, data.path);
      }
    };
    const list = (dir) => ops.get(`${ep.list(dir, hidden)}&limit=${PAGE}`);
    list(path)
      .catch((error) => {
        // 盘符消失、共享权限收回也可能直接返回错误。断线等临时故障保留原路径供重试。
        if (fromPreference && ['WORKDIR_NOT_FOUND', 'ROLE_FORBIDDEN'].includes(error.code)) return { exists: false };
        throw error;
      })
      .then(async (data) => {
        if (!alive) return;
        if (fromPreference && (data.exists === false || data.denied)) {
          const home = await list('');
          loaded(home, true);
        } else loaded(data);
      })
      .catch((error) => {
        request.observations = null;
        if (alive) setState((s) => ({ data: s.data, error }));
      });
    return () => {
      alive = false;
      if (listing.current === request) listing.current = null;
      unpublish?.();
    };
  }, [id, device, path, fromPreference, hidden, tick, active, routed]);
  const data = state.data;
  const sep = data?.os === 'windows' ? '\\' : '/';
  const onMetadata = useCallback((file, { size, mtime_ms }) => {
    if (!Number.isSafeInteger(size) || size < 0 || !Number.isSafeInteger(mtime_ms)) return;
    listing.current?.observations?.set(file, { size, mtime_ms });
    const patch = (item) => item.size === size && item.mtime_ms === mtime_ms ? item : { ...item, size, mtime_ms };
    setOpen((prev) => prev?.path === file ? patch(prev) : prev);
    setState((prev) => {
      const dir = prev.data;
      if (!dir?.path || !dir.entries?.length) return prev;
      const slash = dir.os === 'windows' ? '\\' : '/';
      const index = dir.entries.findIndex((e) => !e.is_dir && join(dir.path, e.name, slash) === file);
      if (index < 0) return prev;
      const row = patch(dir.entries[index]);
      if (row === dir.entries[index]) return prev;
      const entries = dir.entries.slice();
      entries[index] = row;
      return { ...prev, data: { ...dir, entries } };
    });
  }, []);
  // 很大的文件夹一次取 PAGE 项，“再显示 N 项”接着取（排序只对已经取到的）
  const loadMore = async () => {
    const request = listing.current;
    if (!data || more || !request || request.observations) return;
    request.observations = new Map();
    setMore(true);
    try {
      const page = await ops.get(`${ep.list(data.path, hidden)}&offset=${data.entries.length}&limit=${PAGE}`);
      if (listing.current !== request) return;
      const r = withObservedMetadata(page, request.observations);
      setState((st) => (st.data?.path === r.path ? { data: { ...st.data, entries: [...st.data.entries, ...r.entries], total: r.total } } : st));
    } catch (e) {
      if (listing.current === request) toast(errorText(t, e), 'error');
    } finally {
      request.observations = null;
      if (listing.current === request) setMore(false);
    }
  };
  // 列表 / 图标（图片、视频显示缩略图）
  const [grid, setGridState] = useState(() => readStore(GRID_KEY, false));
  const setGrid = (v) => {
    setGridState(v);
    writeStore(GRID_KEY, v);
  };
  const workdir = useSessions()?.known(id)?.workdir ?? null;
  const marks = useGitMarks(id, ops, data?.path, sep, tick, active);
  // 记住看到哪：真正到了的文件夹（不是“空 = 当前目录”），打开的文件
  useEffect(() => {
    if (!data?.path || (routed && (data.exists === false || data.denied))) return;
    const o = open && { name: open.name, path: open.path, size: open.size, mtime_ms: open.mtime_ms };
    writeView(viewKey, { path: data.path, hidden, open: o });
  }, [viewKey, routed, data?.path, data?.exists, data?.denied, hidden, open?.path, open?.size, open?.mtime_ms]);
  // “在文件中显示”：去它所在的文件夹，列表到了再打开它（是隐藏文件就把隐藏文件打开）
  const openAt = (file) => {
    const dir = parentDir(file);
    if (!dir) return;
    const name = file.slice(dir.length).replace(/^[\\/]/, '');
    if (name.startsWith('.')) setHidden(true);
    setPending(file);
    setOpen(null);
    setFilter('');
    setSearching(false);
    if (data?.path === dir) reload();
    else setPath(dir);
  };
  useEffect(() => {
    if (reveal?.path) openAt(reveal.path);
  }, [reveal?.n]);
  useEffect(() => {
    if (!pending || !data?.entries || state.loading) return;
    if (data.path !== parentDir(pending)) return;
    setPending(null);
    const name = pending.slice(data.path.length).replace(/^[\\/]/, '');
    const e = data.entries.find((x) => x.name === name);
    if (!e) {
      toast(t('fb.reveal_gone', { name }), 'error');
      return;
    }
    setOpen({ ...e, path: pending });
    requestAnimationFrame(() => listRef.current?.querySelector(`[data-name="${CSS.escape(name)}"]`)?.scrollIntoView({ block: 'center' }));
  }, [pending, data, state.loading]);
  // 换了文件夹：清掉勾选、筛选、光标；回到上一级时光标落在刚才那个文件夹上（§9.5）
  const lastDir = useRef(null);
  useEffect(() => {
    setChecked(new Set());
    setFilter('');
    setDeep(false);
    const from = lastDir.current;
    lastDir.current = data?.path ?? null;
    if (from && data?.path && parentDir(from) === data.path) {
      const name = from.slice(data.path.length).replace(/^[\\/]/, '');
      requestAnimationFrame(() => {
        const row = listRef.current?.querySelector(`[data-name="${CSS.escape(name)}"]`);
        if (!row) return;
        setCursorPath(from);
        row.scrollIntoView({ block: 'center' });
        row.classList.add('fb-flash');
        setTimeout(() => row.classList.remove('fb-flash'), 1200);
      });
    } else setCursorPath(null);
  }, [data?.path]);
  // 路径很长（手机上）时把面包屑滚到最右，露出当前文件夹
  const crumbsRef = useRef(null);
  useEffect(() => {
    const el = crumbsRef.current;
    if (el) el.scrollLeft = el.scrollWidth;
  }, [data?.path]);
  const setSort = (key) => {
    const next = { key, dir: sort.key === key ? -sort.dir : key === 'name' ? 1 : -1 };
    setSortState(next);
    writeStore(SORT_KEY, next);
  };
  const setWidth = (w) => {
    setPreviewW(w);
    writeStore(WIDTH_KEY, w);
  };
  const entries = useMemo(() => {
    if (!data?.entries) return [];
    const q = filter.trim().toLowerCase();
    const list = q ? data.entries.filter((e) => e.name.toLowerCase().includes(q)) : data.entries;
    return sortEntries(list, sort).map((e) => ({ ...e, path: join(data.path, e.name, sep) }));
  }, [data, filter, sort, sep]);
  const cursor = cursorPath == null ? -1 : entries.findIndex((e) => e.path === cursorPath);
  const setCursor = (index) => setCursorPath(entries[index]?.path ?? null);
  const go = (p) => {
    setOpen(null);
    setPath(p);
  };
  const deepOn = deep && searching && filter.trim();
  const found = useDeepSearch(ops, data?.path ? [data.path] : [], filter, hidden, active && deep && searching);
  // 手机：预览是整屏的、多选是一种模式，返回键先关它们（§7）
  useLayer(active && touchUi && searching, () => { setSearching(false); setFilter(''); });
  useLayer(active && touchUi && checked.size > 0, () => setChecked(new Set()));
  useLayer(active && touchUi && Boolean(open), () => setOpen(null));
  const insert = onInsert && ((p) => onInsert(`${quotePath(p, data?.os)} `));
  const insertLabel = t(insertTo === 'chat' ? 'fb.insert_chat' : 'fb.insert');
  const copyPaths = (paths) =>
    navigator.clipboard?.writeText(paths.join('\n')).then(
      () => toast(t(paths.length > 1 ? 'fb.copied_n' : 'fb.copied', { n: paths.length })),
      () => toast(t('fb.copy_failed'), 'error'),
    );
  const failed = (e) => toast(errorText(t, e), 'error');

  // ---------- 文件管理 ----------
  const mkdir = () =>
    setDialog({
      title: t('fb.new_folder'),
      confirm: t('fb.create'),
      initial: '',
      run: async (name) => {
        await ops.post('/fs/mkdir', { path: data.path, name });
        reload();
      },
    });
  const newFile = () =>
    setDialog({
      title: t('fv.new_file'),
      confirm: t('fb.create'),
      initial: '',
      run: async (name) => {
        const p = join(data.path, name, sep);
        await ops.post('/fs/write', { path: p, content: '', create: true });
        reload();
        setOpen({ name, path: p, size: 0, mtime_ms: Date.now(), edit: true });
      },
    });
  // 预览里另存为、解压之后：打开新的文件 / 去新的文件夹
  const openPath = (p, isDir) => (isDir ? go(p) : openAt(p));
  // 相对会话目录的路径（会话的“文件”标签里）
  const relOf = (p) => {
    const root = workdir?.replace(/[\\/]+$/, '');
    return root && p.startsWith(`${root}${sep}`) ? p.slice(root.length + 1) : null;
  };
  const rename = (entry) =>
    setDialog({
      title: t('fb.rename_title', { name: entry.name }),
      confirm: t('fb.rename'),
      initial: entry.name,
      isDir: entry.is_dir,
      run: async (name) => {
        const r = await ops.post('/fs/rename', { path: entry.path, name });
        if (open?.path === entry.path) setOpen(null);
        reload();
        return r;
      },
    });
  const names = (list) => list.slice(0, 5).map((e) => e.name).join('、') + (list.length > 5 ? t('fb.and_more', { n: list.length }) : '');
  /** 永久删除（回收站用不了时，或者电脑上的看看版本太旧）。 */
  const destroy = async (list) => {
    let done = 0;
    for (const entry of list) {
      try {
        // eslint-disable-next-line no-await-in-loop
        await ops.post('/fs/delete', { path: entry.path });
        done += 1;
        if (open?.path === entry.path) setOpen(null);
      } catch (e) {
        failed(e);
      }
    }
    if (done) toast(list.length === 1 ? t('fb.deleted', { name: list[0].name }) : t('fb.deleted_n', { n: done }));
  };
  /** 删除 = 放进回收站（电脑上保留 7 天），提示条上能撤销；放不进去的再问一次永久删除。 */
  const remove = async (list) => {
    if (!list.length || offline) return;
    const one = list.length === 1 ? list[0] : null;
    const ok = await confirm(
      one
        ? { title: t(one.is_dir ? 'fb.delete_dir_title' : 'fb.delete_title', { name: one.name }), body: t(one.is_dir ? 'fb.trash_dir_body' : 'fb.trash_body', { path: one.path }), confirm: t('fb.delete'), danger: true }
        : { title: t('fb.delete_n_title', { n: list.length }), body: t('fb.trash_n_body', { names: names(list) }), confirm: t('fb.delete'), danger: true },
    );
    if (!ok) return;
    let r;
    try {
      r = await ops.post('/fs/trash', { paths: list.map((e) => e.path) });
    } catch (e) {
      if (e.status !== 404) {
        failed(e);
        return;
      }
      r = { items: [], failed: list.map((x) => ({ path: x.path, code: 'TRASH_UNAVAILABLE' })) };
    }
    setChecked(new Set());
    if (open && r.items.some((x) => x.path === open.path)) setOpen(null);
    const ids = r.items.map((x) => x.id);
    if (ids.length) {
      const undo = () =>
        ops.post('/fs/restore', { ids }).then((res) => {
          const back = res.items.filter((x) => x.to).length;
          if (back) toast(t('fb.restored', { n: back }));
          if (back < ids.length) toast(errorText(t, { code: res.items.find((x) => x.code)?.code }), 'error');
          reload();
        }, failed);
      toast(one ? t('fb.trashed', { name: one.name }) : t('fb.trashed_n', { n: ids.length }), 'ok', { label: t('fb.undo'), onClick: undo });
    }
    const noBin = r.failed.filter((x) => x.code === 'TRASH_UNAVAILABLE');
    const other = r.failed.filter((x) => x.code !== 'TRASH_UNAVAILABLE');
    if (other.length) toast(`${baseName(other[0].path)}：${errorText(t, { code: other[0].code })}`, 'error');
    if (noBin.length) {
      const rest = list.filter((e) => noBin.some((x) => x.path === e.path));
      const sure = await confirm({ title: t('fb.perm_title', { n: rest.length }), body: t('fb.perm_body', { names: names(rest) }), confirm: t('fb.delete_forever'), danger: true });
      if (sure) await destroy(rest);
    }
    reload();
  };
  // 移动 / 复制：先放进剪贴板，到了要放的文件夹再“放到这里”
  const cut = (list, op) => {
    if (!list.length) return;
    setClip({ op, items: list.map(({ path: p, name, is_dir }) => ({ path: p, name, is_dir })), device: device ?? null });
    setChecked(new Set());
    toast(t(op === 'move' ? 'fb.clip_move' : 'fb.clip_copy', { n: list.length }));
  };
  const paste = async () => {
    const c = clip;
    if (!c || !canWrite) return;
    if ((c.device ?? null) !== (device ?? null)) {
      toast(t('fb.clip_other_device'), 'error');
      return;
    }
    try {
      const r = await ops.post(`/fs/${c.op}`, { paths: c.items.map((e) => e.path), dest: data.path });
      const bad = r.items.filter((x) => x.code);
      const good = r.items.length - bad.length;
      if (c.op === 'move') setClip(null);
      if (good) toast(t(c.op === 'move' ? 'fb.moved_n' : 'fb.copied_n_files', { n: good }));
      if (bad.length) toast(`${baseName(bad[0].path)}：${errorText(t, { code: bad[0].code })}`, 'error');
    } catch (e) {
      failed(e.status === 404 ? { code: 'CLIENT_TOO_OLD' } : e);
    }
    reload();
  };
  const [zip, setZip] = useState(null);
  const zipRef = useRef(null);
  const cancelZip = () => {
    zipRef.current?.abort();
    zipRef.current = null;
    setZip(null);
  };
  useEffect(() => {
    setZip(null);
    return () => {
      zipRef.current?.abort();
      zipRef.current = null;
    };
  }, [device]);
  const download = async (list) => {
    if (!list.length || zipRef.current) return;
    if (list.length === 1 && !list[0].is_dir) {
      batch.run(list);
      return;
    }
    const external = managedDownloads || plainLinksWork() || rtcMode;
    const ctrl = new AbortController();
    try {
      let handle = null;
      if (external && !managedDownloads) toast(t('fb.zip_start', { n: list.length }));
      if (!external) {
        zipRef.current = ctrl;
        // 必须紧接用户点击调用，不能等 ZIP 打包或取到响应头之后再弹。移动端仍走原下载流程。
        if (!touchUi && window.isSecureContext && window.top === window && typeof window.showSaveFilePicker === 'function') {
          const stem = (list.length === 1 ? list[0].name : baseName(parentDir(list[0].path))).replace(/[\\/:*?"<>|]/g, '_');
          try {
            handle = await window.showSaveFilePicker({
              suggestedName: `${stem || 'files'}.zip`,
              types: [{ description: 'ZIP', accept: { 'application/zip': ['.zip'] } }],
            });
          } catch (e) {
            if (e.name === 'AbortError') return;
            throw e;
          }
          if (ctrl.signal.aborted) return;
        }
        setZip({ n: list.length });
      }
      await saveZip(list.map((e) => e.path), device, ctrl.signal, (received, total, saving) => {
        if (!ctrl.signal.aborted) setZip({ received, total, saving });
      }, handle);
      if (handle && !ctrl.signal.aborted) toast(t('fb.zip_saved', { name: handle.name }));
    } catch (e) {
      if (!ctrl.signal.aborted) {
        if (e instanceof ZipMemoryLimitError) toast(t('fb.zip_limit', { size: formatBytes(ZIP_MEMORY_LIMIT) }), 'error');
        else if (e?.code && typeof e.code === 'string') failed(e);
        else toast(t('fb.zip_failed'), 'error');
      }
    } finally {
      if (zipRef.current === ctrl) {
        zipRef.current = null;
        setZip(null);
      }
    }
  };
  const zipStatus = zip && (
    <div className="fb-progress" role="status">
      <Download size={15} aria-hidden="true" />
      <span className="small grow">
        {zip.saving ? t('fb.zip_saving') : zip.n ? t('fb.zip_start', { n: zip.n }) : t('fb.zip_receiving', { size: formatBytes(zip.received) })}
        {!zip.saving && zip.total ? ` / ${formatBytes(zip.total)} (${Math.min(100, Math.floor((zip.received / zip.total) * 100))}%)` : ''}
      </span>
      <button type="button" className="btn btn-plain btn-icon" disabled={zip.saving} onClick={cancelZip} aria-label={t('dl.cancel')} title={t('dl.cancel')}>
        <X size={15} />
      </button>
    </div>
  );
  const toChat = (list) => {
    const text = `${list.map((e) => quotePath(e.path, data?.os)).join(' ')} `;
    if (onInsert) onInsert(text);
    else if (openSession) setChatPick(text);
  };
  const upload = async (selection) => {
    if (!canUpload) return;
    const controller = new AbortController();
    setPreparing(controller);
    let destinations;
    try {
      const items = await selection;
      if (controller.signal.aborted || !items.length) return;
      destinations = await prepareUpload(items, data.path, (body) => ops.post('/fs/mkdir', body), controller.signal);
    } catch (error) {
      if (!controller.signal.aborted) failed(error);
      reload();
      return;
    } finally {
      setPreparing(null);
    }
    if (controller.signal.aborted || !destinations.size) return reload();
    store.add(destinations.keys(), {
      destinations,
      onDone: (fresh, all) => {
        const bad = all.filter((x) => x.state === 'error');
        if (bad.length) toast(t('files.failed', { name: bad[0].name, reason: t(`files.err.${bad[0].error?.code}`, { defaultValue: errorText(t, bad[0].error) }) }), 'error');
        if (fresh.length) toast(t('fb.uploaded', { n: fresh.length }));
        store.clearFinished();
        reload();
      },
    });
  };
  const busy = tasks.filter((x) => ACTIVE.includes(x.state));
  const pct = busy.length ? Math.floor((busy.reduce((n, x) => n + Math.min(x.sent, x.size), 0) / Math.max(1, busy.reduce((n, x) => n + x.size, 0))) * 100) : 0;
  const hasFiles = (e) => Array.from(e.dataTransfer?.types ?? []).includes('Files');
  const canWrite = Boolean(data?.path && data.exists !== false && !data.denied && !offline);

  const canUpload = canWrite && !state.loading && !state.error && !preparing;
  const pickUpload = (e) => {
    upload(pickedFiles(e.target.files));
    e.target.value = '';
  };

  // ---------- 勾选 ----------
  const picked = entries.filter((e) => checked.has(e.name));
  const pickedBytes = picked.reduce((n, e) => n + (e.is_dir ? 0 : e.size ?? 0), 0);
  const toggle = (name) =>
    setChecked((cur) => {
      const next = new Set(cur);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  const allOn = entries.length > 0 && picked.length === entries.length;
  const toggleAll = () => setChecked(allOn ? new Set() : new Set(entries.map((e) => e.name)));

  // ---------- 打开、上一个 / 下一个、键盘 ----------
  const activate = (e) => (e.is_dir ? go(e.path) : setOpen(e));
  // 电脑上右键一行：打开 / 下载 / 复制路径 / 改名 / 删除；右键的行已经勾选时对所有勾选的操作
  const rowRef = useRef(null);
  const rowMenu = useContextMenu(() => {
    const e = rowRef.current;
    if (!e) return [];
    const many = checked.has(e.name) && checked.size > 1;
    const picks = many ? entries.filter((x) => checked.has(x.name)) : [e];
    return [
      !many && { icon: e.is_dir ? Folder : Eye, label: t('action.open'), onClick: () => activate(e) },
      picks.some((x) => !x.is_dir) && { icon: Download, label: t('files.download'), onClick: () => batch.run(picks) },
      insert && !many && { icon: TextCursorInput, label: insertLabel, onClick: () => insert(e.path) },
      { icon: Copy, label: t('fb.copy_path'), onClick: () => copyPaths(picks.map((x) => x.path)) },
      picks.every((x) => relOf(x.path)) && { icon: Copy, label: t('fv.copy_rel'), onClick: () => copyPaths(picks.map((x) => relOf(x.path))) },
      'sep',
      !many && { icon: PenLine, label: t('fb.rename'), disabled: offline, onClick: () => rename(e) },
      { icon: Trash2, label: t('fb.delete'), danger: true, disabled: offline, onClick: () => remove(picks) },
    ];
  });
  const files = entries.filter((e) => !e.is_dir);
  const openIdx = open ? files.findIndex((e) => e.path === open.path) : -1;
  const step = (d) => {
    const next = files[openIdx + d];
    if (!next) return;
    setOpen(next);
    setCursor(entries.indexOf(next));
  };
  useEffect(() => {
    if (cursor < 0) return;
    listRef.current?.querySelector(`[data-idx="${cursor}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [cursor]);
  const onKey = (e) => {
    // 搜索命中是独立按钮，不能把键盘操作应用到背后不可见的目录行。
    if (deepOn || e.target.closest('input, textarea, [role="dialog"]')) return;
    const mod = e.metaKey || e.ctrlKey;
    const cur = entries[cursor];
    const sel = picked.length ? picked : cur ? [cur] : [];
    const k = e.key.toLowerCase();
    if (mod && !e.shiftKey && k === 'a') {
      e.preventDefault();
      setChecked(new Set(entries.map((x) => x.name)));
    } else if (mod && !e.shiftKey && (k === 'x' || k === 'c') && sel.length) {
      e.preventDefault();
      cut(sel, k === 'x' ? 'move' : 'copy');
    } else if (mod && !e.shiftKey && k === 'v' && clip) {
      e.preventDefault();
      paste();
    } else if (mod && e.shiftKey && k === 'c' && sel.length) {
      e.preventDefault();
      copyPaths(sel.map((x) => x.path));
    } else if (e.key === 'F2' && cur) {
      e.preventDefault();
      rename(cur);
    } else if ((e.key === 'Delete' || (mod && e.key === 'Backspace')) && sel.length) {
      e.preventDefault();
      remove(sel);
    } else if (e.altKey && e.key === 'ArrowUp' && data?.parent) {
      e.preventDefault();
      go(data.parent);
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const n = Math.min(entries.length - 1, Math.max(0, cursor + (e.key === 'ArrowDown' ? 1 : -1)));
      setCursor(n);
      // 开着预览时跟着换（像 Finder 的快速查看）
      if (open && entries[n] && !entries[n].is_dir) setOpen(entries[n]);
    } else if (e.key === 'Enter' && entries[cursor]) {
      e.preventDefault();
      activate(entries[cursor]);
    } else if (e.key === ' ' && entries[cursor]) {
      e.preventDefault();
      toggle(entries[cursor].name);
    } else if (e.key === 'Backspace' && !mod && data?.parent) {
      e.preventDefault();
      go(data.parent);
    } else if (e.key === '/' || ((e.ctrlKey || e.metaKey) && e.key === 'f')) {
      e.preventDefault();
      setSearching(true);
      requestAnimationFrame(() => searchRef.current?.focus());
    } else if (e.key === 'Escape') {
      if (checked.size) setChecked(new Set());
      else if (open) setOpen(null);
    }
  };

  const now = Date.now();
  const sortBtn = (key, label, cls) => (
    <button type="button" className={`fb-th ${cls}`} onClick={() => setSort(key)} aria-sort={sort.key === key ? (sort.dir > 0 ? 'ascending' : 'descending') : undefined}>
      <span>{label}</span>
      {sort.key === key ? sort.dir > 0 ? <ChevronUp size={13} aria-hidden="true" /> : <ChevronDown size={13} aria-hidden="true" /> : <ArrowUpDown size={12} aria-hidden="true" className="fb-th-idle" />}
    </button>
  );
  const prevNext = open && files.length > 1 && (
    <>
      <button type="button" className="btn btn-plain btn-icon" disabled={openIdx <= 0} onClick={() => step(-1)} aria-label={t('fb.prev')} title={t('fb.prev')}>
        <ChevronLeft size={17} />
      </button>
      <button type="button" className="btn btn-plain btn-icon" disabled={openIdx < 0 || openIdx >= files.length - 1} onClick={() => step(1)} aria-label={t('fb.next')} title={t('fb.next')}>
        <ChevronRight size={17} />
      </button>
    </>
  );
  const sizePv = (next) => {
    if (next === 'full' && pv !== 'full') pvPrev.current = pv;
    setPv(next);
  };
  const togglePv = (which) => sizePv(pv === which ? (which === 'full' ? pvPrev.current : 'normal') : which);
  const pvExtra = open && (
    <>
      {prevNext}
      <SizeButtons wide={pv === 'wide'} onWide={() => togglePv('wide')} full={pv === 'full'} onFull={() => togglePv('full')} onNewTab={() => openViewTab({ id: ep.id, device: device ?? selectedDevice(), path: open.path })} />
    </>
  );
  useEffect(() => {
    if (!open) setPv('normal');
  }, [open]);
  // 换了大小（全屏挪进挪出会丢焦点）：焦点放回预览，键盘接着能用
  const pvSeen = useRef(pv);
  useEffect(() => {
    if (pvSeen.current === pv) return;
    pvSeen.current = pv;
    const el = pvWrap.current;
    if (el && !el.contains(document.activeElement)) el.focus({ preventScroll: true });
  }, [pv]);
  // Esc 一档一档退（全屏 → 原来那档 → 和列表并排；并排时照旧）；焦点在预览里时 W 放大、F 全屏
  useEffect(() => {
    if (!open || !sizeable || !active) return undefined;
    const key = (e) => {
      const inside = pvWrap.current?.contains(e.target);
      // 放大、全屏时 Esc 不管焦点在哪（挪动之后焦点可能掉到 body 上）；W / F 只在预览里
      if (e.key === 'Escape' && pv !== 'normal' && (inside || !e.target.closest?.('.fb-list, input, textarea'))) {
        if (e.target.closest?.('.cm-panels, .fv-goto, .menu-pop-list, .modal-backdrop')) return;
        e.preventDefault();
        e.stopPropagation();
        setPv(pv === 'full' ? pvPrev.current : 'normal');
        return;
      }
      const k = inside || pv === 'full' ? sizeKey(e) : null;
      if (!k) return;
      e.preventDefault();
      e.stopPropagation();
      if (k === 'full' && pv !== 'full') pvPrev.current = pv;
      setPv(pv === k ? (k === 'full' ? pvPrev.current : 'normal') : k);
    };
    window.addEventListener('keydown', key, true);
    return () => window.removeEventListener('keydown', key, true);
  }, [open, pv, active]);
  const longPress = useLongPress((e) => toggle(e.name));
  const clipHere = clipNow && (clipNow.device ?? null) === (device ?? null) ? clipNow : null;
  const pickbar = !deepOn && checked.size > 0 && (
    <div className="fb-pickbar" role="toolbar" aria-label={t('fb.picked_actions')}>
      <button type="button" className="btn btn-plain btn-icon" onClick={() => setChecked(new Set())} aria-label={t('fb.pick_clear')} title={t('fb.pick_clear')}>
        <X size={16} />
      </button>
      <span className="small grow ellipsis">
        <b>{t('fb.picked', { n: picked.length })}</b>
        {pickedBytes > 0 && <span className="muted"> · {formatBytes(pickedBytes)}</span>}
      </span>
      <button type="button" className="btn btn-plain fb-act" onClick={() => download(picked)} disabled={!!batch.busy || !!zip || offline} title={t('fb.dl_zip_hint')}>
        <Download size={16} aria-hidden="true" />
        <span className="fb-act-label">{t('fb.download')}</span>
      </button>
      {(insert || openSession) && (
        <button type="button" className="btn btn-plain fb-act" onClick={() => toChat(picked)} title={insert ? insertLabel : t('fb.to_chat')}>
          {insert ? <TextCursorInput size={16} aria-hidden="true" /> : <MessagesSquare size={16} aria-hidden="true" />}
          <span className="fb-act-label">{insert ? t(insertTo === 'chat' ? 'fb.insert_chat_short' : 'fb.insert_short') : t('fb.to_chat_short')}</span>
        </button>
      )}
      <button type="button" className="btn btn-plain fb-act" onClick={() => cut(picked, 'move')} disabled={offline} title={t('fb.move_hint')}>
        <FolderInput size={16} aria-hidden="true" />
        <span className="fb-act-label">{t('fb.move')}</span>
      </button>
      <button type="button" className="btn btn-plain fb-act" onClick={() => cut(picked, 'copy')} disabled={offline} title={t('fb.copy_hint')}>
        <CopyPlus size={16} aria-hidden="true" />
        <span className="fb-act-label">{t('fb.copy_to')}</span>
      </button>
      <button type="button" className="btn btn-plain fb-act" onClick={() => copyPaths(picked.map((e) => e.path))} title={t('fb.copy_paths')}>
        <Copy size={16} aria-hidden="true" />
        <span className="fb-act-label">{t('fb.copy_paths_short')}</span>
      </button>
      <button type="button" className="btn btn-plain fb-act fb-danger" onClick={() => remove(picked)} disabled={offline} title={t('fb.delete')}>
        <Trash2 size={16} aria-hidden="true" />
        <span className="fb-act-label">{t('fb.delete')}</span>
      </button>
    </div>
  );
  return (
    <div
      className={`fb ${open ? 'fb-has-preview' : ''} ${open && pv === 'wide' ? 'fb-max' : ''} ${dropping ? 'fb-dropping' : ''} ${checked.size ? 'fb-picking' : ''} ${insert ? 'fb-with-insert' : ''}`}
      onDragOver={(e) => {
        if (!hasFiles(e)) return;
        e.preventDefault();
        if (canUpload) setDropping(true);
      }}
      onDragLeave={(e) => !e.currentTarget.contains(e.relatedTarget) && setDropping(false)}
      onDrop={(e) => {
        if (!hasFiles(e)) return;
        e.preventDefault();
        setDropping(false);
        if (canUpload) upload(droppedFiles(e.dataTransfer));
      }}
    >
      {quick && (
        <Modal open wide className="fb-qa-dialog" title={t('fb.qa')} onClose={() => setQuick(false)}>
          <button type="button" className="btn btn-plain btn-icon fb-qa-close" onClick={() => setQuick(false)} aria-label={t('action.close')}><X size={18} /></button>
          <QuickAccess active={active} device={device} ops={ops} onGo={(p) => { setQuick(false); go(p); }} onOpen={(p) => { setQuick(false); openAt(p); }} />
        </Modal>
      )}
      <div className="fb-bar">
        {routed && (
          <button type="button" className="btn btn-plain fb-quick-btn" onClick={() => setQuick(true)} aria-haspopup="dialog">
            <Zap size={16} aria-hidden="true" />{t('fb.qa')}
          </button>
        )}
        <button type="button" className="btn btn-plain btn-icon" disabled={!data?.parent} onClick={() => go(data.parent)} aria-label={t('fb.up')} title={t('fb.up_hint')}>
          <ArrowUp size={17} />
        </button>
        <nav className="fb-crumbs" ref={crumbsRef} aria-label={t('fb.location')}>
          {crumbs(data?.path, sep).map((c, i, all) => (
            <span key={c.path} className="fb-crumb">
              {i > 0 && c.name !== '/' && all[i - 1].name !== '/' && <ChevronRight size={13} aria-hidden="true" className="muted" />}
              <button type="button" className="fb-crumb-btn" onClick={() => go(c.path)} aria-current={i === all.length - 1 ? 'location' : undefined}>
                {c.name}
              </button>
            </span>
          ))}
        </nav>
        {data?.path && (
          <button type="button" className="btn btn-plain btn-icon" onClick={() => copyPaths([data.path])} aria-label={t('fb.copy_path')} title={t('fb.copy_path')}>
            <Copy size={16} />
          </button>
        )}
        {data?.path && (
          <button
            type="button"
            className={`btn btn-plain btn-icon ${fav.has(data.path) ? 'on' : ''}`}
            onClick={() => toast(t(fav.toggle(data.path) ? 'fb.fav_added' : 'fb.fav_removed'))}
            aria-pressed={fav.has(data.path)}
            aria-label={t('fb.fav')}
            title={t('fb.fav')}
          >
            <Star size={16} className={fav.has(data.path) ? 'fb-fav-on' : ''} />
          </button>
        )}
        {onNewHere && canWrite && (
          <button type="button" className="btn btn-plain btn-icon" onClick={() => onNewHere(data.path)} aria-label={t('fb.new_here')} title={t('fb.new_here')}>
            <MessageSquarePlus size={17} />
          </button>
        )}
        {id && (
          <button type="button" className="btn btn-plain btn-icon" onClick={() => go('')} aria-label={t('fb.cwd')} title={t('fb.cwd')}>
            <LocateFixed size={17} />
          </button>
        )}
        {data?.home && (
          <button type="button" className="btn btn-plain btn-icon" onClick={() => go(data.home)} aria-label={t('fb.home')} title={t('fb.home')}>
            <Home size={17} />
          </button>
        )}
      </div>
      <div className="fb-tools">
        <button type="button" className="btn btn-primary btn-sm" disabled={!canUpload} onClick={() => fileInput.current?.click()} title={t('fb.upload_hint')}>
          <Upload size={16} aria-hidden="true" />{t('fb.upload_files')}
        </button>
        <input ref={fileInput} type="file" multiple hidden onChange={pickUpload} />
        {canPickFolder && (
          <>
            <button type="button" className="btn btn-secondary btn-sm" disabled={!canUpload} onClick={() => folderInput.current?.click()}>
              <FolderUp size={16} aria-hidden="true" />{t('fb.upload_folder')}
            </button>
            <input ref={folderInput} type="file" webkitdirectory="" multiple hidden onChange={pickUpload} />
          </>
        )}
        <button type="button" className="btn btn-plain fb-act" disabled={!canWrite} onClick={mkdir} aria-label={t('fb.new_folder')} title={t('fb.new_folder')}>
          <FolderPlus size={17} aria-hidden="true" />
          <span className="fb-act-label">{t('fb.new_folder')}</span>
        </button>
        <button type="button" className="btn btn-plain btn-icon" disabled={!canWrite} onClick={newFile} aria-label={t('fv.new_file')} title={t('fv.new_file')}>
          <FilePlus size={17} aria-hidden="true" />
        </button>
        <div className="fb-view-tools">
          <button
            type="button"
            className={`btn btn-plain btn-icon ${searching || filter ? 'on' : ''}`}
            onClick={() => {
              const next = !searching;
              setSearching(next);
              if (next) requestAnimationFrame(() => searchRef.current?.focus());
              else setFilter('');
            }}
            aria-pressed={searching}
            aria-label={t('fb.search')}
            title={t('fb.search_hint')}
          >
            <Search size={17} />
          </button>
          <button type="button" className="btn btn-plain btn-icon" onClick={() => setGrid(!grid)} aria-label={t(grid ? 'fv.view_list' : 'fv.view_grid')} title={t(grid ? 'fv.view_list' : 'fv.view_grid')}>
            {grid ? <ListIcon size={17} /> : <LayoutGrid size={17} />}
          </button>
          <button type="button" className={`btn btn-plain btn-icon ${hidden ? 'on' : ''}`} onClick={() => setHidden(!hidden)} aria-pressed={hidden} aria-label={t('fb.hidden')} title={t('fb.hidden')}>
            {hidden ? <Eye size={17} /> : <EyeOff size={17} />}
          </button>
          <button type="button" className="btn btn-plain btn-icon" onClick={reload} aria-label={t('term.reload')} title={t('term.reload')}>
            <RefreshCw size={17} className={state.loading ? 'spin' : ''} />
          </button>
        </div>
      </div>
      {(searching || filter) && (
        <div className="fb-search">
          <Search size={15} aria-hidden="true" className="muted" />
          <input
            ref={searchRef}
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder={t('fb.search_ph')}
            spellCheck={false}
            onKeyDown={(e) => {
              if (e.key === 'Escape') {
                setFilter('');
                setSearching(false);
                listRef.current?.focus();
              } else if (e.key === 'ArrowDown' || e.key === 'Enter') {
                e.preventDefault();
                if (deepOn) {
                  const first = listRef.current?.querySelector('.fb-hit');
                  if (e.key === 'Enter') first?.click();
                  else first?.focus();
                  return;
                }
                setCursor(0);
                if (e.key === 'Enter' && entries[0]) activate(entries[0]);
                else listRef.current?.focus();
              }
            }}
          />
          {filter && !deepOn && <span className="muted small">{t('fb.search_count', { n: entries.length, total: data?.entries?.length ?? 0 })}</span>}
          {deepOn && found && <span className="muted small">{found.loading ? t('fb.deep_busy') : t('fb.deep_count', { n: found.items.length })}</span>}
          <button type="button" className={`btn btn-plain fb-deep ${deep ? 'on' : ''}`} onClick={() => setDeep(!deep)} aria-pressed={deep} title={t('fb.deep_hint')}>
            {t('fb.deep')}
          </button>
        </div>
      )}
      {clipHere && (
        <div className="fb-clipbar" role="status">
          {clipHere.op === 'move' ? <Scissors size={15} aria-hidden="true" /> : <CopyPlus size={15} aria-hidden="true" />}
          <span className="small grow ellipsis">{t(clipHere.op === 'move' ? 'fb.clip_move_bar' : 'fb.clip_copy_bar', { n: clipHere.items.length, names: names(clipHere.items) })}</span>
          <button type="button" className="btn btn-primary btn-sm" disabled={!canWrite} onClick={paste} title={t('fb.paste_hint')}>
            <ClipboardPaste size={15} aria-hidden="true" />
            {t('fb.paste_here')}
          </button>
          <button type="button" className="btn btn-plain btn-icon" onClick={() => setClip(null)} aria-label={t('fb.clip_cancel')} title={t('fb.clip_cancel')}>
            <X size={15} />
          </button>
        </div>
      )}
      {offline && data && <div className="fb-offline small">{t('fb.offline')}</div>}
      {preparing && (
        <div className="fb-progress" role="status">
          <span className="small grow">{t('fb.preparing_upload')}</span>
          <button type="button" className="btn btn-plain btn-icon" onClick={() => preparing.abort()} aria-label={t('files.cancel')}><X size={15} /></button>
        </div>
      )}
      {busy.length > 0 && (
        <div className="fb-progress" role="status">
          <span className="small">{t('fb.uploading', { n: busy.length, pct })}</span>
          <div className="files-bar grow" aria-hidden="true">
            <i style={{ width: `${pct}%` }} />
          </div>
          <button type="button" className="btn btn-plain btn-icon" onClick={() => store.cancelWhere((x) => ACTIVE.includes(x.state))} aria-label={t('files.cancel')} title={t('files.cancel')}>
            <X size={15} />
          </button>
        </div>
      )}
      {zipStatus}
      {batch.busy && (
        <div className="fb-progress" role="status">
          <Download size={15} aria-hidden="true" />
          <span className="small ellipsis grow">{t('fb.dl_progress', { n: batch.busy.n, total: batch.busy.total, name: batch.busy.name })}</span>
        </div>
      )}
      {!touchUi && pickbar}
      <div className="fb-main" ref={mainRef}>
        <div className={`fb-list ${grid ? 'fb-grid' : ''}`} role="grid" aria-busy={state.loading} aria-rowcount={entries.length} tabIndex={0} ref={listRef} onKeyDown={onKey}>
          {!deepOn && data && !data.denied && entries.length > 0 && (
            <div className="fb-head" role="row">
              <span className="fb-c-check" role="columnheader">
                <input type="checkbox" checked={allOn} ref={(el) => el && (el.indeterminate = picked.length > 0 && !allOn)} onChange={toggleAll} aria-label={t('fb.pick_all')} />
              </span>
              {sortBtn('name', t('fb.name'), 'fb-c-name')}
              {sortBtn('mtime', t('fb.mtime'), 'fb-c-time')}
              {sortBtn('size', t('fb.size'), 'fb-c-size')}
              <span className="fb-c-acts" aria-hidden="true" />
            </div>
          )}
          {state.error && <p className="fb-pad small" style={{ color: 'var(--danger)' }}>{errorText(t, state.error)}</p>}
          {state.fallback && <p className="fb-pad small muted" role="status">{t('fb.start_fallback', { path })}</p>}
          {data?.denied && <p className="fb-pad small muted">{t('fb.denied')}</p>}
          {data && !data.exists && <p className="fb-pad small muted">{t('fb.moved')}</p>}
          {!deepOn && data && !data.denied && data.entries.length === 0 && <p className="fb-pad small muted">{t('fb.empty')}</p>}
          {!deepOn && data && data.entries.length > 0 && entries.length === 0 && <p className="fb-pad small muted">{t('fb.search_none', { q: filter })}</p>}
          {deepOn && found && (
            <div className="fb-deep-list">
              {found.error && <p className="fb-pad small" style={{ color: 'var(--danger)' }}>{searchFailure(t, found.error)}</p>}
              {!found.loading && !found.error && !found.items.length && <p className="fb-pad small muted">{t('fb.search_none', { q: filter })}</p>}
              {found.items.map((h) => (
                <HitRow key={h.path} hit={h} now={now} sub={relDir(h.path, data?.path) || '.'} onPick={(x) => (x.is_dir ? go(x.path) : openAt(x.path))} />
              ))}
              {found.truncated && <p className="muted small fb-pad">{t('fb.deep_more')}</p>}
            </div>
          )}
          {!deepOn && entries.map((e, idx) => {
            const { kind, Icon } = fileKind(e.name, e.is_dir);
            const selected = open?.path === e.path;
            const on = checked.has(e.name);
            const time = fileTime(t, e.mtime_ms, now);
            const size = e.is_dir ? '' : formatBytes(e.size ?? NaN);
            const mark = marks.get(e.path);
            return (
              <div key={e.name} role="row" data-idx={idx} data-name={e.name} aria-selected={selected || on} className={`fb-row ${selected ? 'selected' : ''} ${on ? 'picked' : ''} ${cursor === idx ? 'cursor' : ''}`} {...longPress.bind(e)} onContextMenu={(ev) => {
                rowRef.current = e;
                longPress.bind(e).onContextMenu(ev);
                if (!ev.defaultPrevented) rowMenu.bind.onContextMenu(ev);
              }}>
                <span className="fb-c-check">
                  <input type="checkbox" checked={on} onChange={() => toggle(e.name)} aria-label={t('fb.pick', { name: e.name })} />
                </span>
                <button
                  type="button"
                  className="fb-name fb-c-name"
                  onClick={(ev) => {
                    // 长按刚勾上：这次松手不算点；手机多选模式里点一下是勾选 / 取消
                    if (longPress.fired.current) {
                      longPress.fired.current = false;
                      return;
                    }
                    setCursor(idx);
                    if (checked.size && (touchUi || ev.metaKey || ev.ctrlKey)) toggle(e.name);
                    else if (ev.shiftKey && cursor >= 0 && !touchUi) {
                      const [a, b] = [Math.min(cursor, idx), Math.max(cursor, idx)];
                      setChecked((cur) => new Set([...cur, ...entries.slice(a, b + 1).map((x) => x.name)]));
                    } else if ((ev.metaKey || ev.ctrlKey) && !touchUi) toggle(e.name);
                    else activate(e);
                  }}
                  title={e.path}
                >
                  {grid && !e.is_dir && (IMAGE.test(e.name) || VIDEO.test(e.name)) ? (
                    <Thumb path={e.path} mtime={e.mtime_ms} device={device ?? (id ? terminalDevice(id) : selectedDevice())} fallback={<Icon size={34} aria-hidden="true" className={`fb-ico fb-ico-${kind}`} />} />
                  ) : (
                    <Icon size={grid ? 34 : 18} aria-hidden="true" className={`fb-ico fb-ico-${kind}`} />
                  )}
                  <span className="fb-name-text">
                    <span className="fb-name-main">
                      {e.name}
                      {e.link && <Link2 size={12} aria-label={t('fb.link')} className="muted fb-link" />}
                      {mark && (mark === 'dir' ? <i className="fb-git-dot" title={t('fb.git_dir')} /> : <b className={`fb-git fb-git-${mark === '!' ? 'x' : mark}`} title={t(`fb.git_${mark === '!' ? 'x' : mark}`, { defaultValue: t('fb.git_M') })}>{mark}</b>)}
                    </span>
                    {/* 窄的时候（开着预览、手机）时间和大小挪到名字下面 */}
                    <span className="fb-sub muted" title={fullTime(e.mtime_ms)}>{[time, size].filter(Boolean).join(' · ')}</span>
                  </span>
                </button>
                <span className="fb-c-time muted small" title={fullTime(e.mtime_ms)}>{time}</span>
                <span className="fb-c-size muted small">{size}</span>
                <span className="fb-acts fb-c-acts">
                  {insert && (
                    <button type="button" className="btn btn-plain btn-icon fb-more" onClick={() => insert(e.path)} aria-label={insertLabel} title={insertLabel}>
                      <TextCursorInput size={15} />
                    </button>
                  )}
                  {e.is_dir && onNewHere && (
                    <button type="button" className="btn btn-plain btn-icon fb-more" onClick={() => onNewHere(e.path)} aria-label={`${t('fb.new_here_dir')} ${e.name}`} title={t('fb.new_here_dir')}>
                      <MessageSquarePlus size={15} />
                    </button>
                  )}
                  {!e.is_dir && (
                    <button type="button" className="btn btn-plain btn-icon" onClick={() => batch.run([e])} aria-label={`${t('files.download')} ${e.name}`} title={t('files.download')}>
                      <Download size={15} />
                    </button>
                  )}
                  <button type="button" className="btn btn-plain btn-icon fb-more" disabled={offline} onClick={() => rename(e)} aria-label={`${t('fb.rename')} ${e.name}`} title={t('fb.rename')}>
                    <PenLine size={15} />
                  </button>
                  <button type="button" className="btn btn-plain btn-icon fb-more fb-danger" disabled={offline} onClick={() => remove([e])} aria-label={`${t('fb.delete')} ${e.name}`} title={t('fb.delete')}>
                    <Trash2 size={15} />
                  </button>
                </span>
              </div>
            );
          })}
          {!deepOn && !filter && data?.total > data?.entries?.length && (
            <button type="button" className="fb-more-rows" onClick={loadMore} disabled={more}>
              {more ? t('fb.loading') : t('fv.load_more', { shown: data.entries.length, total: data.total })}
            </button>
          )}
        </div>
        {open && <Splitter box={mainRef} width={previewW} onWidth={setWidth} />}
        {open && pvFull.slot}
        {open && pvFull.portal(
          <div className={`fb-preview-wrap ${pv === 'full' ? 'fb-full' : ''}`} style={{ '--fb-pw': `${previewW}px` }} ref={pvWrap} tabIndex={-1} role={pv === 'full' ? 'dialog' : undefined} aria-modal={pv === 'full' || undefined}>
            <Preview
              key={JSON.stringify([viewKey, open.path])}
              ep={ep}
              entry={open}
              onMetadata={onMetadata}
              sep={sep}
              onClose={() => setOpen(null)}
              onInsert={insert}
              insertLabel={insertLabel}
              extra={pvExtra}
              device={device}
              active={active}
              onAsk={insert && insertTo === 'chat' ? onInsert : openSession ? setChatPick : null}
              edit={Boolean(open.edit)}
              onOpenPath={openPath}
            />
          </div>
        )}
      </div>
      {dropping && (
        <div className="fb-drop" aria-hidden="true">
          <Upload size={26} />
          <p>{t('fb.drop', { dir: data?.path ?? '' })}</p>
        </div>
      )}
      {touchUi && pickbar}
      {rowMenu.menu}
      <NameDialog dialog={dialog} onClose={() => setDialog(null)} />
      {chatPick && openSession && <ChatPick device={device} text={chatPick} onClose={() => setChatPick(null)} openSession={openSession} />}
    </div>
  );
}
