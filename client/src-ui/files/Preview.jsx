import { consoleHost } from '../shared/consoleHost.js';
import { useMe } from '../shared/me.jsx';
import { useStatus } from '../App.jsx';
// 一个文件的预览（docs/FILES_REDO_DESIGN_2026-11-24.md）：“文件”页右边、对话里点开的文件（ChatView 的 FileViewer）都用它。
// 代码和文字（CodeMirror，CodeView.jsx：按原编码读写、分段看大文件、对比、草稿、外部改动）、图片（含 SVG）、音视频（Vidstack）、
// Markdown / CSV / 网页 / JSON / 笔记本的“好看的”看法、办公文件（OfficePreview.jsx）、压缩包、十六进制（files/views.jsx）。
import { BookOpen, Braces, Check, ChevronDown, ChevronUp, CirclePlay, Code2, Copy, CopyPlus, Download, ExternalLink, FileArchive, FileCode, FilePen, FileSpreadsheet, FileText, FolderOpen, GitCompare, Globe, Hash, Image as ImageIcon, Maximize2, MessageSquarePlus, Save, ScrollText, Share2, Sparkles, TextCursorInput, WrapText, X } from 'lucide-react';
import { lazy, Suspense, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { deviceApi, deviceUrlWith, fetchRaw, isLocalDevice, localApi, rtcMode, saveViaFrame, selectedDevice, terminalDevice } from '../shared/api.js';
import { errorText } from '../shared/i18n.js';
import { previewUrls } from '../shared/previewUrls.js';
import ImageViewer from '../shared/ImageViewer.jsx';
import { isDesktopApp, touchUi, useLayer } from '../shared/layers.js';
import { managedDownloads, startAppDownload } from '../shared/DownloadManager.jsx';
import Markdown, { isMarkdown } from '../shared/Markdown.jsx';
import { OFFICE_MAX, officeKind, parseCsv, WHOLE } from '../shared/office.js';
import PopMenu from '../shared/PopMenu.jsx';
import { relativeTime } from '../shared/time.js';
import { Button, ErrorNote, Field, Modal, Seg, Spinner, useConfirm, useToast } from '../shared/ui.jsx';
import { copyText } from '../shared/chatCopy.js';
import { formatBytes } from '../shared/xfer.js';
import { DocxView, PptxView, renderOffice, SheetView } from '../pages/OfficePreview.jsx';
import { discardFileDrafts, editDraft, fileDrafts } from './drafts.js';
import { fullHtml, htmlSiteUrl, HTML_MAX, HTML_SANDBOX } from './html.js';
import { EDIT_MAX, ENCODINGS, eolLabel, noRoute, READ_LEN, readText, statFile } from './text.js';
import { ARCHIVE, ArchiveEntry, ArchiveView, EditBar, HexView, HTML, HtmlView, JsonTree, Notebook, PdfView, useBlobImages } from './views.jsx';

export const IMAGE = /\.(png|jpe?g|gif|webp|bmp|ico|avif|svg)$/i;
/** 像日志的文件：预览时提供“跟随” */
const LOGLIKE = /\.(log|out|err|jsonl|ndjson)$|(^|[._-])log$/i;
export const VIDEO = /\.(mp4|m4v|webm|mov|mkv|ogv)$/i;
export const AUDIO = /\.(mp3|m4a|aac|wav|flac|ogg|oga|opus)$/i;
/** 远程又不能用普通链接时（多台电脑、不经 WebRTC）音视频只能整个取回来再放：太大就不放了 */
const MEDIA_FETCH_MAX = 512 * 1024 * 1024;
/** 一键复制文件内容的最大大小：超过此值禁止复制，避免大文件卡死剪贴板或只复制到分段内容 */
const COPY_MAX = 512 * 1024;
const Player = lazy(() => import('../shared/MediaPlayer.jsx'));
const CodeView = lazy(() => import('../shared/CodeView.jsx'));

/**
 * 音视频的播放地址：能用普通链接时直接指向下载接口（`inline=1`，边下边播）；远程经 WebRTC 时同样，
 * 用 `__lldev` 指定电脑（Service Worker 转发，Range 照常）。都不行时返回 null（只能取回来再放）。
 */
export function mediaSrc(ep, path, device) {
  const href = `/api${ep.download(path)}&inline=1`;
  return rtcMode || ep.plain ? deviceUrlWith(href, device) : null;
}

async function savePreviewCopy(ep, entry, device) {
  const current = consoleHost.downloadLease?.() ?? (() => true);
  if (!current()) return;
  const blob = await (await fetchRaw(ep.download(entry.path), { device: device ?? undefined })).blob();
  if (!current()) return;
  const url = URL.createObjectURL(blob);
  const a = Object.assign(document.createElement('a'), { href: url, download: entry.name });
  document.body.appendChild(a);
  try { a.click(); } finally {
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 30000);
  }
}

/** 下载：能用普通链接时直接打开；远程多台电脑时先取回再保存（普通链接带不了 X-LL-Device）。 */
function DownloadLink({ ep, entry, device, size = 15, className = '' }) {
  const { t } = useTranslation();
  const toast = useToast();
  const label = t('files.download');
  const cls = `btn btn-plain btn-icon ${className}`.trim();
  if (managedDownloads) {
    const saveApp = async () => {
      try {
        await startAppDownload(`/api${ep.download(entry.path)}`, { filename: entry.name, ep, device: device ?? undefined });
      } catch (e) {
        toast(errorText(t, e), 'error');
      }
    };
    return (
      <button type="button" className={cls} onClick={saveApp} aria-label={label} title={label}>
        <Download size={size} />
      </button>
    );
  }
  if (ep.plain) {
    return (
      <a className={cls} href={deviceUrlWith(`/api${ep.download(entry.path)}`, device)} download={entry.name} aria-label={label} title={label} onClick={() => toast(t('fb.dl_start_one', { name: entry.name }))}>
        <Download size={size} />
      </a>
    );
  }
  const save = async () => {
    toast(t('fb.dl_start_one', { name: entry.name }));
    // 远程（WebRTC）：经 iframe 边收边存，不整个取进内存
    if (rtcMode) return saveViaFrame(`/api${ep.download(entry.path)}`, device ?? selectedDevice());
    try {
      await savePreviewCopy(ep, entry, device);
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };
  return (
    <button type="button" className={cls} onClick={save} aria-label={label} title={label}>
      <Download size={size} />
    </button>
  );
}

/** 旧格式转换的进度：准备转换器（电脑下载 / 取到浏览器）、转换中 */
function stageText(t, { stage, done, total }) {
  const pct = total ? Math.min(99, Math.floor((done / total) * 100)) : null;
  if (stage === 'convert') return t('fb.x2t_convert');
  if (stage === 'unpack') return t('fb.x2t_unpack');
  const key = stage === 'download' ? 'fb.x2t_download' : 'fb.x2t_fetch';
  return pct == null ? t(key, { progress: done ? formatBytes(done) : '' }) : t(key, { progress: `${pct}%` });
}

/** Markdown 里的相对图片路径 → 这台电脑上的绝对路径。 */
function resolve(dir, rel, sep) {
  if (/^([\\/]|[A-Za-z]:[\\/])/.test(rel)) return rel;
  const parts = dir.split(/[\\/]/);
  for (const seg of rel.split(/[\\/]/)) {
    if (seg === '..') parts.length > 1 && parts.pop();
    else if (seg && seg !== '.') parts.push(seg);
  }
  const out = parts.join(sep);
  return out || sep;
}

/** 一段文字有几行（分段看时算最后一行的行号） */
const lineCount = (s) => {
  let n = 1;
  for (let i = s.indexOf('\n'); i >= 0; i = s.indexOf('\n', i + 1)) n += 1;
  return s.endsWith('\n') ? n - 1 : n;
};

/** 跳到第几行：标题栏下面的一个小输入框（Ctrl/⌘+G） */
function GotoLine({ max, onGo, onClose }) {
  const { t } = useTranslation();
  const [v, setV] = useState('');
  return (
    <form
      className="fv-goto"
      onSubmit={(e) => {
        e.preventDefault();
        const n = parseInt(v, 10);
        if (n > 0) onGo(n);
      }}
    >
      <Hash size={14} aria-hidden="true" />
      <input
        autoFocus
        inputMode="numeric"
        value={v}
        onChange={(e) => setV(e.target.value.replace(/\D/g, ''))}
        onKeyDown={(e) => e.key === 'Escape' && (e.stopPropagation(), onClose())}
        placeholder={max ? t('fv.goto_ph_max', { max }) : t('fv.goto_ph')}
        aria-label={t('fv.goto')}
      />
      <button type="submit" className="btn btn-primary btn-sm">
        {t('fv.goto_go')}
      </button>
      <button type="button" className="btn btn-plain btn-icon" onClick={onClose} aria-label={t('action.close')}>
        <X size={15} />
      </button>
    </form>
  );
}

/** 另存为：输入完整路径（默认同一个文件夹里的“副本”） */
function SaveAs({ path, sep, onSave, onClose }) {
  const { t } = useTranslation();
  const dot = path.lastIndexOf('.');
  const cut = dot > path.lastIndexOf(sep) ? dot : path.length;
  const [v, setV] = useState(`${path.slice(0, cut)} ${t('fv.copy_suffix')}${path.slice(cut)}`);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);
  return (
    <Modal open onClose={onClose} title={t('fv.save_as')}>
      <form
        onSubmit={async (e) => {
          e.preventDefault();
          setBusy(true);
          setError(null);
          try {
            await onSave(v.trim());
            onClose();
          } catch (err) {
            setError(err);
          }
          setBusy(false);
        }}
      >
        <Field label={t('fv.save_as_path')}>
          <input className="input" value={v} onChange={(e) => setV(e.target.value)} autoFocus spellCheck={false} />
        </Field>
        {error && <ErrorNote error={error} />}
        <div className="modal-actions">
          <Button variant="ghost" type="button" onClick={onClose}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" busy={busy} disabled={!v.trim()}>
            {t('fb.save')}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

/** 文字文件的几种“好看的”看法：Markdown 排版、CSV 表格、网页、JSON 树、笔记本 */
function richKind(name, office) {
  if (isMarkdown(name)) return 'md';
  if (office === 'csv') return 'csv';
  if (HTML.test(name)) return 'html';
  if (/\.ipynb$/i.test(name)) return 'ipynb';
  if (/\.(json|jsonl|ndjson|geojson)$/i.test(name)) return 'json';
  return null;
}

/**
 * 一个文件的预览（“文件”页右边；对话页里点到的文件也用它，见 ChatView 的 FileViewer）。
 * 对话页另外传：focus（{ from, to }：标出这几行并滚过去）、extra（标题栏关闭按钮前的按钮）。
 * `device`：文件在哪台电脑（远程播放音视频时用）；`active`：看不见时（切到别的标签、别的会话）把正在放的停下、不查外部改动。
 * `insertLabel`：填路径按钮的说明（对话会话里填进输入框，其他填进终端）。
 * `edit`：打开就进编辑（对话页 /memory 刚新建的空 CLAUDE.md）；`diff`：打开就看和会话开始前比改了什么。
 * `onOpenPath(path)`：另存为、解压之后打开新的文件 / 文件夹（“文件”页传）。
 * `linked`：false 时不提供填进对话 / 评论这几行（新标签页里的查看页，旁边没有对话）。
 * 文字（设计稿 §4）：按原编码读写（/fs/read、/fs/write），可以换编码；大文件分段看；没存的改动记成草稿；
 * 外面改了文件：只读时自动重读，编辑时提示（对比 / 用磁盘上的 / 保留我的）。
 */
export function Preview({ ep, entry, onClose, onInsert, insertLabel, sep, focus = null, extra = null, extraMenu = null, device = null, active = true, onAsk, edit = false, diff: diffInit = false, onOpenPath, onDirty, onMetadata, linked = true }) {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const [state, setState] = useState({ loading: true });
  const [readAttempt, setReadAttempt] = useState(0);
  const dev = device ?? (ep.id ? terminalDevice(ep.id) : selectedDevice());
  const ops = deviceApi(dev ?? undefined);
  const rawOpts = dev ? { device: dev } : {};
  const me = useMe();
  const {status} = useStatus();
  const devKey = consoleHost.fileKey?.(me, status, dev) ?? dev ?? 'self';
  // 编辑（§9.4 J5）：草稿放在 ref 里（每个字都 setState 会让编辑器重建）；dirty 只用来显示“未保存”
  const [editing, setEditing] = useState(false);
  const [editBase, setEditBase] = useState('');
  const draft = useRef('');
  const [dirty, setDirty] = useState(false);
  useEffect(() => {
    onDirty?.(dirty);
  }, [dirty, onDirty]);
  const [saving, setSaving] = useState(false);
  const [sel, setSel] = useState(null);
  const [follow, setFollow] = useState(false);
  const shareRequest = useRef(null);
  const [sharing, setSharing] = useState(false);
  const cm = useRef(null);
  const keepScroll = useRef(null);
  const body = useRef(null);
  // 没传 onAsk：对话里点开的文件，“让 AI 改”填进这个会话的对话输入框；传 null 表示不提供
  const ask = onAsk === undefined ? (linked && ep.id ? (text) => {
    window.dispatchEvent(new CustomEvent(`ll-chat-insert:${ep.id}`, { detail: text }));
    if (touchUi) onClose?.();
  } : null) : onAsk;
  const [wrap, setWrap] = useState(true);
  const office = officeKind(entry.name);
  const rich = richKind(entry.name, office);
  // Markdown 看排版效果 / 源码，CSV 看表格 / 源码……；要标出某几行时先看源码；JSON 默认看源码
  const [rendered, setRendered] = useState(!focus?.from && rich !== 'json');
  const image = IMAGE.test(entry.name);
  const video = VIDEO.test(entry.name);
  const audio = !video && AUDIO.test(entry.name);
  const media = video || audio;
  const whole = WHOLE.includes(office);
  const archive = ARCHIVE.test(entry.name);
  const [zoom, setZoom] = useState(false);
  const [hex, setHex] = useState(false);
  const [arcEntry, setArcEntry] = useState(null);
  const [goto, setGoto] = useState(false);
  const [saveAs, setSaveAs] = useState(false);
  // 标出的行（对话里点进来的；跳到行时换成跳到的那一行）
  const [mark, setMark] = useState(focus);
  // 外部改动：flash 显示“已更新”；conflict：编辑中文件被改了 / 保存时发现被改了；gone：文件被删了
  const [flash, setFlash] = useState(false);
  useEffect(() => {
    if (!flash) return;
    const timer = setTimeout(() => setFlash(false), 2000);
    return () => clearTimeout(timer);
  }, [flash]);
  const [conflict, setConflict] = useState(null);
  const [comparison, setComparison] = useState(null);
  const diskText = comparison?.text ?? null;
  const [gone, setGone] = useState(false);
  const [draftHints, setDraftHints] = useState([]);
  const editSession = useRef(null);
  // 对比（§4.4）：和会话开始前（first）/ 这一轮开始前（turn）的版本比
  const [diffOn, setDiffOn] = useState(Boolean(diffInit && ep.id));
  const [diffAt, setDiffAt] = useState('first');
  const [base, setBase] = useState(null);
  const [chunks, setChunks] = useState(null);
  const doc = state.doc ?? null;
  const readEpoch = useRef(0);
  useLayoutEffect(() => () => {
    readEpoch.current++;
    editSession.current = null;
  }, [entry.path, devKey, ep.id]);
  // Use confirmed disk bytes, including the BOM and original encoding. Keep
  // the editor's base separate from a newer disk version under comparison.
  useLayoutEffect(() => {
    if (doc && !doc.legacy && !doc.estimatedSize) onMetadata?.(entry.path, doc);
  }, [entry.path, doc?.size, doc?.mtime_ms, doc?.legacy, doc?.estimatedSize, onMetadata]);
  const partial = Boolean(doc && state.text != null && (doc.offset > 0 || doc.end < doc.size));
  const lineStart = doc?.line ?? 1;
  const lastLine = doc?.text != null ? lineStart + lineCount(doc.text) - 1 : 0;

  /** 读文字：opts = { offset, line, encoding }；keep：外面改了自动重读（停在原来的位置） */
  const loadText = async (opts = {}, { keep = false, quiet = false } = {}) => {
    const turn = ++readEpoch.current;
    const visible = consoleHost.access?.lease();
    if (!quiet) setState((st) => ({ ...st, loading: true }));
    try {
      const r = await readText(ops, ep, entry.path, { ...opts, fetchRaw: (p) => fetchRaw(p, rawOpts) });
      if (turn !== readEpoch.current || (visible && !visible())) return;
      if (keep) keepScroll.current = body.current?.querySelector('.cm-scroller')?.scrollTop ?? null;
      setState({ doc: r, text: r.text });
      setGone(false);
      return r;
    } finally {
      if (!quiet && turn === readEpoch.current) setState((st) => st.loading ? { ...st, loading: false } : st);
    }
  };

  useEffect(() => {
    const scope = previewUrls();
    const { signal } = scope;
    if (media) {
      const src = mediaSrc(ep, entry.path, dev);
      if (src) setState({ media: src });
      else if ((entry.size ?? 0) > MEDIA_FETCH_MAX) setState({ office: 'media_big' });
      else {
        setState({ loading: true });
        fetchRaw(ep.download(entry.path), { ...rawOpts, signal })
          .then((r) => r.blob())
          .then((b) => {
            const url = scope.create(b);
            if (url) setState({ media: url });
          })
          .catch((error) => !signal.aborted && setState({ error }));
      }
      return scope.dispose;
    }
    if (archive) {
      setState({ archive: true });
      return undefined;
    }
    // 浏览器不能在页面里显示 PDF（安卓上的 Chrome 等）：用 pdf.js 自己画
    const noPdf = office === 'pdf' && navigator.pdfViewerEnabled === false;
    if (office === 'other' || (whole && entry.size > OFFICE_MAX)) {
      setState({ office: office === 'other' ? 'other' : 'too_big' });
      return undefined;
    }
    setState({ loading: true });
    if (image || whole) {
      // 图片、PDF、Word、Excel、PowerPoint 取整个文件
      fetchRaw(ep.download(entry.path), { ...rawOpts, signal })
        .then(async (res) => {
          const blob = await res.blob();
          if (signal.aborted) return;
          if (image) {
            // SVG 当图片看（<img> 里的 SVG 不会跑脚本）；类型不对时浏览器不显示，按扩展名补上
            const url = scope.create(/\.svg$/i.test(entry.name) ? new Blob([blob], { type: 'image/svg+xml' }) : blob);
            setState({ url });
            return;
          }
          if (noPdf) {
            setState({ pdf: blob });
            return;
          }
          // 旧格式要先转换（第一次还要准备转换器），把进度显示出来
          const onStage = (stage) => !signal.aborted && setState({ loading: true, stage });
          let view = null;
          let code = 'failed';
          try {
            view = await renderOffice(office, blob, { ops, device: dev, onStage, signal });
          } catch (e) {
            code = { X2T_CLIENT_OLD: 'x2t_old', X2T_DOWNLOAD_FAILED: 'x2t_download', X2T_TOO_LARGE: 'too_big' }[e?.code] ?? 'failed';
          }
          scope.adopt(view?.url);
          if (!signal.aborted) setState(view ? { view } : { office: code });
        })
        .catch((error) => !signal.aborted && setState({ error }));
    } else {
      (async () => {
        let r = await readText(ops, ep, entry.path, { fetchRaw: (p) => fetchRaw(p, { ...rawOpts, signal }) });
        // 大文件：要标出的行不在第一段里，从那一行附近读
        if (!signal.aborted && focus?.from && r.text != null && !r.legacy && r.end < r.size && focus.from > (r.line ?? 1) + lineCount(r.text) - 1) {
          r = await readText(ops, ep, entry.path, { line: focus.from });
        }
        if (!signal.aborted) setState({ doc: r, text: r.text });
      })().catch((error) => !signal.aborted && setState({ error }));
    }
    return scope.dispose;
  }, [entry.path, ep.id, dev, readAttempt]);
  const dir = entry.path.slice(0, Math.max(0, entry.path.lastIndexOf(sep))) || sep;
  const followingHtml = follow && rich === 'html';
  const showRich = rich && rendered && state.text != null && !editing && !diffOn && !followingHtml;
  const csvSheets = useMemo(() => (showRich && rich === 'csv' ? parseCsv(state.text, entry.name) : null), [showRich, rich, state.text, entry.name]);
  const insertText = insertLabel ?? t('fb.insert');
  // Markdown 里的相对图片：能用普通链接时直接指向下载接口，不能时（远程多台电脑）取回来再显示
  const mdBlob = useBlobImages(state.text ?? '', (p, signal) => fetchRaw(ep.download(resolve(dir, p, sep)), { ...rawOpts, signal }).then((r) => r.blob()), rich === 'md' && !ep.plain && showRich);
  const mdImage = ep.plain ? (src) => deviceUrlWith(`/api${ep.download(resolve(dir, src, sep))}&inline=1`, dev) : mdBlob;

  // The tail is a sliding window. Re-read the current file before letting
  // the user edit it or execute an HTML preview of it.
  const stopFollowing = () => {
    setFollow(false);
    setState({ loading: true });
    setReadAttempt((n) => n + 1);
  };
  // 跟随日志（§9.4 J4）：每 2 秒取新增的内容接在后面，滚到最后；看不见时停
  useEffect(() => {
    if (!follow || !active || state.text == null) return undefined;
    let alive = true;
    let from = doc && doc.end < doc.size ? 0 : doc?.size ?? 0;
    let timer = 0;
    const tick = () =>
      ops
        .get(`/fs/tail?path=${encodeURIComponent(entry.path)}&from=${from}`)
        .then((r) => {
          if (!alive) return;
          from = r.size;
          if (r.reset || r.text) setState((st) => ({ ...st, text: (r.reset ? r.text : st.text + r.text).slice(-2_000_000), doc: st.doc && { ...st.doc, size: r.size, end: r.size } }));
        })
        .catch((e) => {
          if (!alive) return;
          stopFollowing();
          toast(errorText(t, e.status === 404 ? { code: 'CLIENT_TOO_OLD' } : e), 'error');
        })
        .finally(() => {
          if (alive) timer = setTimeout(tick, 2000);
        });
    tick();
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [follow, active, entry.path, devKey]);

  // 外部改动（§4.3）：看得见时每 3 秒问一次文件的修改时间；旧版看看没有 /fs/stat 时不查
  const seen = useRef(null);
  seen.current = { mtime: doc?.mtime_ms, size: doc?.size, editing, conflict };
  useEffect(() => {
    if (!active || !doc || doc.legacy || follow || doc.text == null) return undefined;
    let alive = true;
    let timer = 0;
    let off = false;
    const tick = async () => {
      try {
        if (document.visibilityState === 'visible' && !consoleHost.access?.blocked() && !editSession.current?.saving) {
          const turn = readEpoch.current;
          const visible = consoleHost.access?.lease();
          const r = await statFile(ops, entry.path);
          if (!alive || turn !== readEpoch.current || (visible && !visible()) || editSession.current?.saving) return;
          if (r === null) off = true;
          else if (!r.exists) setGone(true);
          else {
            setGone(false);
            const s = seen.current;
            if (r.mtime_ms !== s.mtime || r.size !== s.size) {
              if (s.editing) {
                onMetadata?.(entry.path, r);
                if (!s.conflict || s.conflict.mtime !== r.mtime_ms) setConflict({ kind: 'external', mtime: r.mtime_ms });
              } else {
                const fresh = await loadText({ offset: partial ? doc.offset : undefined, encoding: doc.encoding ?? undefined }, { keep: true, quiet: true });
                if (!alive || !fresh) return;
                setFlash(true);
              }
            }
          }
        }
      } catch {
        /* 一时问不到：下次再问 */
      } finally {
        if (alive && !off) timer = setTimeout(tick, 3000);
      }
    };
    timer = setTimeout(tick, 3000);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [active, entry.path, devKey, doc?.legacy, follow, doc?.text == null, doc?.offset, doc?.mtime_ms, onMetadata]);

  // 对比的基准：会话的检查点（没有时 HEAD），按需取
  useEffect(() => {
    if (!diffOn || !ep.id) return undefined;
    let alive = true;
    setBase(null);
    setChunks(null);
    ops
      .get(`/instances/${ep.id}/checkpoints/base?path=${encodeURIComponent(entry.path)}${diffAt === 'turn' ? '&at=turn' : ''}`)
      .then((r) => alive && setBase(r))
      .catch((error) => alive && setBase({ error }));
    return () => {
      alive = false;
    };
  }, [diffOn, diffAt, entry.path]);

  const plainText = state.text != null && !image && !media && !state.view && !state.office && !state.archive;
  const size = doc?.size ?? entry.size ?? 0;
  const knownText = plainText && !partial && !follow && !(doc?.legacy && doc.estimatedSize);
  const canEdit = knownText && size <= (doc?.legacy ? 1024 * 1024 : EDIT_MAX);
  const canFollow = plainText && !editing && (follow || LOGLIKE.test(entry.name) || (entry.mtime_ms && Date.now() - entry.mtime_ms < 10 * 60_000));
  const canDiff = Boolean(ep.id) && knownText;

  // 草稿：读到内容后看有没有上次没存的
  useEffect(() => {
    if (!doc || doc.text == null || partial || editing) return undefined;
    let alive = true;
    fileDrafts(devKey, entry.path).then(rows => {
      if (alive) setDraftHints(rows.filter(row => row.text !== doc.text));
    });
    return () => {
      alive = false;
    };
  }, [devKey, doc?.mtime_ms, doc?.text, entry.path, partial, editing]);
  const draftTimer = useRef(0);
  const pendingDraft = useRef(null);
  const flushDraft = () => {
    clearTimeout(draftTimer.current);
    pendingDraft.current?.();
    pendingDraft.current = null;
  };
  useEffect(() => {
    const hide = () => { if (document.hidden) flushDraft(); };
    document.addEventListener('visibilitychange', hide);
    window.addEventListener('pagehide', flushDraft);
    return () => {
      document.removeEventListener('visibilitychange', hide);
      window.removeEventListener('pagehide', flushDraft);
      flushDraft();
    };
  }, [devKey, entry.path]);

  const startEdit = (restored = null) => {
    readEpoch.current++;
    const text = restored?.text ?? state.text;
    const session = editDraft(devKey, entry.path, restored);
    session.baseTime = restored?.mtime ?? doc?.mtime_ms;
    editSession.current = session;
    // Restoring an older draft must not make it appear based on the file
    // just loaded from disk. Keep the original stamp on subsequent backups.
    const changed = restored && doc?.mtime_ms != null && session.baseTime !== doc.mtime_ms;
    setConflict(changed ? { kind: 'restored', mtime: doc.mtime_ms } : null);
    setComparison(null);
    draft.current = text;
    setEditBase(text);
    setDirty(!!restored);
    setRendered(false);
    setDraftHints([]);
    setEditing(true);
  };
  // 要求一打开就编辑：内容读到、能编辑时进一次
  const autoEdit = useRef(edit);
  useEffect(() => {
    if (autoEdit.current && !state.loading && canEdit && !editing) {
      autoEdit.current = false;
      startEdit();
    }
  }, [state.loading, canEdit]);
  const endEdit = () => {
    readEpoch.current++;
    clearTimeout(draftTimer.current);
    pendingDraft.current = null;
    editSession.current?.clear();
    editSession.current = null;
    setComparison(null);
    setEditing(false);
    setDirty(false);
    setConflict(null);
  };
  const stopEdit = async () => {
    if (saving) return false;
    if (dirty && !(await confirm({ title: t('fb.edit_discard_title'), body: t('fb.edit_discard_body'), confirm: t('fb.edit_discard'), danger: true }))) return false;
    endEdit();
    return true;
  };
  useLayer(active && touchUi && editing, () => { if (!saving) void stopEdit(); }, { retain: dirty || saving });
  const backUp = async (session, text, mtime) => {
    if (!session || await session.write(text, mtime)) return;
    if (editSession.current === session && !session.warned) {
      session.warned = true;
      toast(t('fv.backup_failed'), 'error');
    }
  };
  const onChange = (v) => {
    draft.current = v;
    if (!dirty) setDirty(true);
    clearTimeout(draftTimer.current);
    const session = editSession.current;
    pendingDraft.current = () => backUp(session, v, session?.baseTime);
    draftTimer.current = setTimeout(flushDraft, 500);
  };
  // 保存时用的换行：混合换行先问一次统一成哪种
  const eolChoice = useRef(null);
  const writeOpts = async () => {
    if (!doc || doc.legacy) return {};
    // 单行文件没有换行符，服务返回 null。只有 mixed 才需要确认。
    let eol = doc.eol === 'mixed' ? eolChoice.current : doc.eol || 'lf';
    if (!eol) {
      const major = doc.eol_major ?? 'lf';
      if (!(await confirm({ title: t('fv.eol_mixed_title'), body: t('fv.eol_mixed_body', { eol: eolLabel(major) }), confirm: t('fv.eol_unify', { eol: eolLabel(major) }) }))) return null;
      eol = major;
      eolChoice.current = major;
    }
    return { encoding: doc.encoding ?? undefined, eol, bom: doc.bom };
  };
  const save = async (force = false, override = null) => {
    const session = editSession.current;
    if (!session || session.saving || saving) return undefined;
    if (!force && conflict) {
      toast(t('fv.conflict_save', { name: entry.name }), 'error');
      return undefined;
    }
    const visible = consoleHost.access?.lease();
    const opts = override ?? (await writeOpts());
    if (!opts || session !== editSession.current || session.saving || (visible && !visible())) return undefined;
    const text = draft.current;
    readEpoch.current++;
    session.saving = true;
    setSaving(true);
    try {
      // "Overwrite" applies only to the version the user saw. If it has
      // changed again, ask again instead of silently replacing a third edit.
      const expected = force ? (comparison?.mtime ?? conflict?.mtime) : session.baseTime;
      const r = await ops.post('/fs/write', { path: entry.path, content: text, if_mtime: doc?.legacy && !expected ? undefined : expected ?? undefined, ...opts });
      if (session !== editSession.current) return undefined;
      if (r.size == null) {
        const stat = await statFile(ops, entry.path).catch(() => null);
        if (session !== editSession.current) return undefined;
        if (stat?.exists && stat.mtime_ms === r.mtime_ms) r.size = stat.size;
      }
      session.baseTime = r.mtime_ms;
      setComparison(null);
      const length = r.size ?? new TextEncoder().encode(text).length;
      setState((st) => ({ ...st, text, doc: {
        ...st.doc, text, mtime_ms: r.mtime_ms, size: length, end: length, offset: 0, estimatedSize: r.size == null,
        encoding: opts.encoding ?? st.doc?.encoding, bom: opts.bom ?? st.doc?.bom, eol: opts.eol ?? st.doc?.eol,
      } }));
      if (draft.current === text) {
        endEdit();
        toast(t('fb.saved', { name: entry.name }));
      } else {
        // Only the submitted text was saved. Leave subsequent edits and the
        // current CodeMirror history alone, now based on the new disk stamp.
        clearTimeout(draftTimer.current);
        pendingDraft.current = null;
        setConflict(null);
        setDirty(true);
        void backUp(session, draft.current, r.mtime_ms);
        toast(t('fv.saved_previous'));
      }
      session.saving = false;
    } catch (e) {
      session.saving = false;
      if (session !== editSession.current) return undefined;
      setSaving(false);
      if (e.code === 'FILE_CHANGED') {
        setComparison(null);
        setConflict({ kind: 'save', mtime: e.params?.mtime_ms });
        return undefined;
      }
      if (e.code === 'ENCODING_UNMAPPABLE') {
        if (await confirm({ title: t('fv.unmappable_title'), body: t('fv.unmappable_body', { char: e.params?.char ?? '?', encoding: e.params?.encoding ?? doc?.encoding }), confirm: t('fv.save_utf8') })) {
          return save(force, { ...opts, encoding: 'UTF-8', bom: false });
        }
        return undefined;
      }
      toast(errorText(t, e.status === 404 && !e.params?.path ? { code: 'CLIENT_TOO_OLD' } : e), 'error');
      return undefined;
    }
    setSaving(false);
    return undefined;
  };
  // 冲突：对比（我的 vs 磁盘上的）/ 用磁盘上的 / 保留我的（覆盖）
  const readConflict = async (replace) => {
    const session = editSession.current;
    if (!session || session.saving) return;
    const turn = ++readEpoch.current;
    const text = draft.current;
    const visible = consoleHost.access?.lease();
    const current = () => turn === readEpoch.current && session === editSession.current &&
      !session.saving && (!visible || visible());
    try {
      const r = await readText(ops, ep, entry.path, { encoding: doc?.encoding ?? undefined });
      if (!current()) return;
      if (typeof r?.text !== 'string' || !Number.isSafeInteger(r.mtime_ms) || r.offset > 0 || r.end < r.size) {
        toast(t('fv.disk_incomplete'), 'error');
        return;
      }
      onMetadata?.(entry.path, r);
      if (replace && draft.current !== text) {
        toast(t('fv.kept_newer'));
        return;
      }
      const reviewed = comparison?.mtime ?? conflict?.mtime;
      if (!replace || (reviewed != null && reviewed !== r.mtime_ms)) {
        setComparison({ text: r.text, mtime: r.mtime_ms });
        if (replace) toast(t('fv.disk_newer'));
        return;
      }
      // Clear the backup only once the replacement has actually arrived.
      endEdit();
      setState({ doc: r, text: r.text });
      setGone(false);
    } catch (e) {
      if (current()) toast(t('fv.disk_failed') + ' ' + errorText(t, e), 'error');
    }
  };
  const conflictDiff = () => readConflict(false);
  const useDisk = () => readConflict(true);
  const keepMine = () => save(true);
  const saveAsPath = async (to) => {
    const opts = (await writeOpts()) ?? {};
    await ops.post('/fs/write', { path: to, content: editing ? draft.current : state.text, create: true, ...opts });
    toast(t('fb.saved', { name: to.split(/[\\/]/).pop() }));
    onOpenPath?.(to);
  };
  const close = async () => {
    if (editing && !(await stopEdit())) return;
    onClose?.();
  };
  const lines = sel ? (sel.from === sel.to ? `${sel.from + lineStart - 1}` : `${sel.from + lineStart - 1}-${sel.to + lineStart - 1}`) : '';
  const askAi = () => {
    if (!ask || !sel) return;
    const code = sel.text.length > 6000 ? `${sel.text.slice(0, 6000)}\n…` : sel.text;
    ask(t('fb.ask_ai_text', { path: entry.path, lines, code }));
  };
  // 评论这几行：作为引用放进对话输入框（和划词评论一样，发出去时带上）
  const comment = () => {
    if (!linked || !ep.id || !sel) return;
    const code = sel.text.length > 4000 ? `${sel.text.slice(0, 4000)}\n…` : sel.text;
    window.dispatchEvent(new CustomEvent(`ll-chat-quote:${ep.id}`, { detail: { quote: `${entry.path}:${lines}\n${code}`, note: '', focus: 'note' } }));
    if (touchUi) onClose?.();
  };
  const canShare = touchUi && !media && typeof navigator.canShare === 'function' && typeof navigator.share === 'function';
  useLayoutEffect(() => {
    if (!canShare) return;
    const cancel = () => {
      shareRequest.current?.abort();
      shareRequest.current = null;
      setSharing(false);
    };
    const hide = () => { if (document.hidden) cancel(); };
    document.addEventListener('ll-cover', cancel);
    document.addEventListener('visibilitychange', hide);
    return () => {
      document.removeEventListener('ll-cover', cancel);
      document.removeEventListener('visibilitychange', hide);
      cancel();
    };
  }, [canShare, active, entry.path, devKey, ep.id, editing, gone, doc?.mtime_ms, doc?.size, entry.mtime_ms, entry.size]);
  const share = async () => {
    if (shareRequest.current || !active || gone || editing || document.hidden) return;
    const lease = consoleHost.mutationLease?.();
    const controller = new AbortController();
    const current = () => !controller.signal.aborted && (!lease || lease());
    if (!current()) return;
    shareRequest.current = controller;
    setSharing(true);
    try {
      // No file survives this user action. A new click must fetch a new copy,
      // even when the content changed without changing the length or timestamp.
      const blob = await (await fetchRaw(ep.download(entry.path), { ...rawOpts, signal: controller.signal })).blob();
      if (!current()) return;
      const file = new File([blob], entry.name, { type: blob.type || 'application/octet-stream' });
      const data = { files: [file], title: entry.name };
      if (!navigator.canShare(data)) {
        toast(t('fb.share_unsupported'), 'error');
        return;
      }
      try {
        await navigator.share(data);
      } catch (e) {
        if (!current() || e?.name !== 'NotAllowedError') throw e;
        // A slow read may exhaust transient user activation. Offer a single,
        // explicit retry of this snapshot. Never reuse it on the next Share.
        const retry = await confirm({
          title: t('fb.share_again'),
          body: t('fb.share_snapshot', { name: entry.name, size: formatBytes(file.size) }),
          confirm: t('fb.share_copy'),
        });
        if (!retry) return;
        if (!current()) return toast(t('fb.share_expired'));
        await navigator.share(data);
      }
    } catch (e) {
      if (!current() || e?.name === 'AbortError') return;
      toast(e?.name === 'NotAllowedError' ? t('fb.share_unsupported') : errorText(t, e), 'error');
    } finally {
      if (shareRequest.current === controller) {
        shareRequest.current = null;
        setSharing(false);
      }
    }
  };
  // 跳到行：在这一段里就直接跳，不在就从那一行附近重读
  const gotoLine = async (n) => {
    setGoto(false);
    if (!partial || (n >= lineStart && n <= lastLine)) {
      if (cm.current) cm.current.gotoLine(n);
      else setMark({ from: n, to: n });
      return;
    }
    try {
      await loadText({ line: n, encoding: doc?.encoding ?? undefined });
      setMark({ from: n, to: n });
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };
  const segment = (offset) => loadText({ offset, encoding: doc?.encoding ?? undefined }).catch((e) => toast(errorText(t, e), 'error'));
  const reencode = (encoding) => loadText({ encoding, offset: partial ? doc.offset : undefined }).catch((e) => toast(errorText(t, e), 'error'));
  // 键盘：Ctrl/⌘+G 跳到行；对比时 [ ] 上一处 / 下一处改动
  const onKeyDown = (e) => {
    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'g' && plainText) {
      e.preventDefault();
      setGoto(true);
      return;
    }
    if (diffOn && !editing && !e.ctrlKey && !e.metaKey && !e.altKey && (e.key === '[' || e.key === ']')) {
      e.preventDefault();
      if (e.key === '[') cm.current?.prevChunk();
      else cm.current?.nextChunk();
    }
  };
  const original = diskText != null ? diskText : diffOn && base && !base.error && base.source !== 'none' && base.text != null ? base.text : null;
  const relMark = mark?.from ? { from: Math.max(1, mark.from - lineStart + 1), to: Math.max(1, (mark.to ?? mark.from) - lineStart + 1) } : null;
  const showCode = plainText && !showRich && !hex && (state.text || editing);
  // 本机站点直接服务完整文件。源码分页只影响编辑器，不能把某一段当成网页。
  const htmlDoc = rich === 'html' && state.text != null && !follow ? doc : null;
  const htmlLocal = htmlDoc && !consoleHost.usb && !rtcMode && isLocalDevice(dev) && !doc.legacy;
  const htmlEnabled = htmlDoc && size <= HTML_MAX && showRich;
  const pendingHtml = useRef(null);
  const [htmlAttempt, setHtmlAttempt] = useState(0);
  const [page, setPage] = useState(null);
  const html = page?.doc === htmlDoc && page?.device === dev && page?.owner === devKey ? page : null;
  const expandHere = consoleHost.base && (!html?.url || consoleHost.os !== 'web');
  const htmlAction = expandHere ? t('fv.expand_html') : t('fv.open_in_browser');
  const loadHtml = async (signal) => {
    if (htmlLocal) {
      try {
        const r = await ops.post('/fs/site', { path: entry.path }, { signal });
        return { url: htmlSiteUrl(r, entry.name), issuedAt: Date.now() };
      } catch (e) {
        if (signal?.aborted || !noRoute(e)) throw e;
        // 旧客户端没有静态目录服务，退回单页预览。
      }
    }
    const text = await fullHtml(htmlDoc, (signal) => fetchRaw(ep.download(entry.path), { ...rawOpts, signal }), signal);
    return { text };
  };
  useEffect(() => {
    setPage(null);
    if (!htmlEnabled) return;
    const controller = new AbortController();
    const finish = (result) => {
      if (!controller.signal.aborted) setPage({ doc: htmlDoc, device: dev, owner: devKey, ...result });
    };
    const pending = loadHtml(controller.signal);
    pendingHtml.current = { doc: htmlDoc, owner: devKey, pending };
    pending.then(finish, (error) => finish({ error }));
    return () => {
      pendingHtml.current = null;
      controller.abort();
    };
  }, [htmlDoc, dev, devKey, entry.path, htmlLocal, htmlEnabled, htmlAttempt]);

  const openingHtml = useRef(null);
  const [opening, setOpening] = useState(false);
  useLayoutEffect(() => () => {
    if (!openingHtml.current) return;
    openingHtml.current.abort();
    openingHtml.current = null;
    setOpening(false);
  }, [htmlDoc, dev, devKey, ep.id, entry.path, active, gone, showRich]);
  const openHtmlBrowser = async () => {
    // The static site expires after ten idle minutes. Keep a loaded page
    // intact, but acquire a fresh URL before opening another view of it.
    const expired = html?.url && Date.now() - html.issuedAt >= 10 * 60 * 1000;
    const read = (signal) => {
      const task = pendingHtml.current;
      if (html?.error || expired) return loadHtml(signal);
      if (html) return html;
      return task?.doc === htmlDoc && task.owner === devKey ? task.pending : loadHtml(signal);
    };
    if (expandHere) {
      // A native window cannot navigate to about:blank. Preserve the current
      // file's sandbox when expanding it, including from a partial source view.
      if (!active || gone || openingHtml.current || !consoleHost.previewHtml) return;
      const lease = consoleHost.mutationLease();
      if (!lease()) return;
      const controller = new AbortController();
      openingHtml.current = controller;
      setOpening(true);
      const valid = () => !controller.signal.aborted && lease();
      try {
        const result = await read(controller.signal);
        if (valid()) consoleHost.previewHtml(result);
      } catch (error) {
        if (valid()) toast(errorText(t, error), 'error');
      } finally {
        if (openingHtml.current === controller) {
          openingHtml.current = null;
          setOpening(false);
        }
      }
      return;
    }
    if (html?.url && !expired) {
      window.open(html.url, '_blank', 'noopener');
      return;
    }
    // 在点击时同步打开，下载完再放入沙盒。不能让远程 HTML 在客户端的源下直接执行。
    const tab = window.open('about:blank', '_blank');
    if (!tab) return;
    tab.opener = null;
    const target = tab.document;
    target.title = entry.name;
    target.body.textContent = t('fb.loading');
    try {
      const result = await read();
      if (tab.closed) return;
      if (result.url) {
        tab.location.replace(result.url);
        return;
      }
      const frame = target.createElement('iframe');
      frame.setAttribute('sandbox', HTML_SANDBOX);
      frame.style.cssText = 'position:fixed;inset:0;width:100%;height:100%;border:0';
      frame.srcdoc = result.text;
      target.body.replaceChildren(frame);
    } catch (error) {
      target.body.textContent = errorText(t, error);
    }
  };
  // 本机桌面应用：在系统文件管理器（访达 / 资源管理器 / 文件管理器）中显示
  const canRevealNative = (isDesktopApp || consoleHost.desktopDownloads) && isLocalDevice(dev) && !rtcMode;
  const revealNative = () => localApi.post('/fs/reveal', { path: entry.path }).catch((e) => toast(errorText(t, e), 'error'));
  const triggerDownload = async () => {
    if (managedDownloads) {
      try {
        await startAppDownload(`/api${ep.download(entry.path)}`, { filename: entry.name, ep, device: dev ?? undefined });
      } catch (e) {
        toast(errorText(t, e), 'error');
      }
      return;
    }
    toast(t('fb.dl_start_one', { name: entry.name }));
    if (ep.plain) {
      const a = Object.assign(document.createElement('a'), { href: deviceUrlWith(`/api${ep.download(entry.path)}`, dev), download: entry.name });
      document.body.appendChild(a);
      a.click();
      a.remove();
      return;
    }
    if (rtcMode) return saveViaFrame(`/api${ep.download(entry.path)}`, dev);
    try {
      await savePreviewCopy(ep, entry, dev);
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };
  const baseMore = plainText
    ? [
        !showRich && { icon: WrapText, label: t('fb.wrap'), checked: wrap, onClick: () => setWrap(!wrap) },
        { icon: Hash, label: `${t('fv.goto')} (Ctrl+G)`, onClick: () => setGoto(true) },
        !doc?.legacy && { icon: FileCode, label: t('fv.hex'), checked: hex, onClick: () => setHex(!hex) },
        !doc?.legacy && { icon: CopyPlus, label: t('fv.save_as'), onClick: () => setSaveAs(true) },
        !doc?.legacy && !editing && doc?.encoding && { head: t('fv.encoding') },
        ...(!doc?.legacy && !editing && doc?.encoding ? ENCODINGS.map((name) => ({ label: name, checked: doc.encoding.toLowerCase() === name.toLowerCase(), onClick: () => reencode(name) })) : []),
      ]
    : state.text === null && !state.loading && !state.office ? [{ icon: FileCode, label: t('fv.hex'), checked: hex, onClick: () => setHex(!hex) }] : [];
  const [copiedContent, setCopiedContent] = useState(false);
  const copyTimer = useRef(0);
  useEffect(() => () => clearTimeout(copyTimer.current), []);
  const copyContentValue = editing ? draft.current : state.text;
  const copyTooLarge = Boolean(!knownText || size > COPY_MAX || (copyContentValue != null && copyContentValue.length > COPY_MAX));
  const canCopyContent = plainText && !state.loading && copyContentValue != null;
  const copyContent = () => {
    if (!canCopyContent || copyTooLarge) return;
    copyText(copyContentValue).then((ok) => {
      if (!ok) return;
      setCopiedContent(true);
      toast(t('fv.copied_content'));
      clearTimeout(copyTimer.current);
      copyTimer.current = setTimeout(() => setCopiedContent(false), 1500);
    });
  };
  const headMore = [
    canCopyContent && !copyTooLarge && { icon: Copy, label: t('fv.copy_content'), onClick: copyContent },
    htmlDoc && size <= HTML_MAX && { icon: ExternalLink, label: htmlAction, disabled: opening || gone, onClick: openHtmlBrowser },
    canRevealNative && { icon: FolderOpen, label: t('fv.reveal_native'), onClick: revealNative },
    ...(extraMenu ?? []),
    { icon: Download, label: t('files.download'), onClick: triggerDownload },
  ].filter(Boolean);
  const moreItems = [...headMore, ...(headMore.length && baseMore.filter(Boolean).length ? ['sep'] : []), ...baseMore].filter(Boolean);
  const encLabel = doc?.encoding && !doc.legacy ? `${doc.encoding}${doc.bom ? ' BOM' : ''} · ${eolLabel(doc.eol)}` : null;
  return (
    <div className="fb-preview" role="region" aria-label={entry.name} onKeyDown={onKeyDown}>
      <div className="fb-preview-head">
        {media ? <CirclePlay size={16} aria-hidden="true" /> : image ? <ImageIcon size={16} aria-hidden="true" /> : office === 'xlsx' || office === 'csv' ? <FileSpreadsheet size={16} aria-hidden="true" /> : archive ? <FileArchive size={16} aria-hidden="true" /> : <FileText size={16} aria-hidden="true" />}
        <b className="ellipsis grow" title={entry.path}>{entry.name}</b>
        {flash && <span className="fv-flash small">{t('fv.updated')}</span>}
        {size > 0 && <span className="muted small fv-size">{formatBytes(size)}</span>}
        {encLabel && (
          <span className="fv-enc">
            <PopMenu
              className="btn btn-plain btn-sm fv-enc-btn"
              icon={null}
              text={encLabel}
              label={t('fv.encoding')}
              disabled={editing}
              items={[{ head: t('fv.encoding_reopen') }, ...ENCODINGS.map((name) => ({ label: name, checked: doc.encoding.toLowerCase() === name.toLowerCase(), onClick: () => reencode(name) }))]}
            />
          </span>
        )}
        {rich && state.text != null && !editing && !diffOn && !followingHtml && (
          // 看效果 / 看源码：两个按钮并排，现在是哪种一眼看得出（以前一个图标显示的是“另一种”）
          <span className="seg seg-xs fv-viewseg" role="group" aria-label={t('fv.view_mode')}>
            <button type="button" aria-pressed={rendered} onClick={() => setRendered(true)} title={t(`fv.rich_${rich}`)}>
              {rich === 'csv' ? <FileSpreadsheet size={14} aria-hidden="true" /> : rich === 'html' ? <Globe size={14} aria-hidden="true" /> : rich === 'json' ? <Braces size={14} aria-hidden="true" /> : <BookOpen size={14} aria-hidden="true" />}
              <span className="fv-viewseg-text">{t(`fv.rich_${rich}`)}</span>
            </button>
            <button type="button" aria-pressed={!rendered} onClick={() => setRendered(false)} title={t('fv.source')}>
              <Code2 size={14} aria-hidden="true" />
              <span className="fv-viewseg-text">{t('fv.source')}</span>
            </button>
          </span>
        )}
        {image && state.url && (
          <button type="button" className="btn btn-plain btn-icon" onClick={() => setZoom(true)} aria-label={t('fb.zoom')} title={t('fb.zoom')}>
            <Maximize2 size={16} />
          </button>
        )}
        {canDiff && (
          <button type="button" className={`btn btn-plain btn-icon ${diffOn ? 'on' : ''}`} onClick={() => setDiffOn(!diffOn)} aria-pressed={diffOn} aria-label={t('fv.diff')} title={t('fv.diff_hint')}>
            <GitCompare size={16} />
          </button>
        )}
        {editing ? (
          <>
            {dirty && <span className="muted small fv-unsaved">{t('fb.unsaved')}</span>}
            {linked && ep.id && sel && (
              <button type="button" className="btn btn-plain btn-icon" onClick={comment} aria-label={t('fv.comment')} title={t('fv.comment_hint')}>
                <MessageSquarePlus size={16} />
              </button>
            )}
            <button type="button" className="btn btn-plain btn-sm" onClick={stopEdit} disabled={saving}>
              {t('fb.edit_cancel')}
            </button>
            <button type="button" className="btn btn-primary btn-sm" onClick={() => save()} disabled={saving || !dirty || !!conflict} title={t('fb.save_hint')}>
              <Save size={15} aria-hidden="true" />
              {t(saving ? 'fb.saving' : 'fb.save')}
            </button>
          </>
        ) : (
          <>
            {ask && sel && (
              <button type="button" className="btn btn-plain btn-sm fb-ask" onClick={askAi} title={t('fb.ask_ai_hint')}>
                <Sparkles size={15} aria-hidden="true" />
                {t('fb.ask_ai')}
              </button>
            )}
            {linked && ep.id && sel && (
              <button type="button" className="btn btn-plain btn-icon" onClick={comment} aria-label={t('fv.comment')} title={t('fv.comment_hint')}>
                <MessageSquarePlus size={16} />
              </button>
            )}
            {canFollow && (
              <button type="button" className={`btn btn-plain btn-icon ${follow ? 'on' : ''}`} onClick={follow ? stopFollowing : () => setFollow(true)} aria-pressed={follow} aria-label={t('fb.follow')} title={t('fb.follow_hint')}>
                <ScrollText size={16} />
              </button>
            )}
            {canEdit && (
              <button type="button" className="btn btn-plain btn-icon" onClick={() => startEdit()} aria-label={t('fb.edit')} title={t('fb.edit')}>
                <FilePen size={16} />
              </button>
            )}
            {onInsert && (
              <button type="button" className="btn btn-plain btn-icon" onClick={() => onInsert(entry.path)} aria-label={insertText} title={insertText}>
                <TextCursorInput size={16} />
              </button>
            )}
            {htmlDoc && size <= HTML_MAX && (
              <button type="button" className="btn btn-plain btn-icon" onClick={openHtmlBrowser}
                disabled={opening || gone} aria-busy={opening} aria-label={htmlAction} title={htmlAction}>
                {opening ? <Spinner size={16} /> : <ExternalLink size={16} />}
              </button>
            )}
            {canRevealNative && (
              <button type="button" className="btn btn-plain btn-icon fv-opt" onClick={revealNative} aria-label={t('fv.reveal_native')} title={t('fv.reveal_native')}>
                <FolderOpen size={16} />
              </button>
            )}
            {canCopyContent && (
              <button
                type="button"
                className="btn btn-plain btn-icon fv-opt"
                disabled={copyTooLarge}
                onClick={copyContent}
                aria-label={copyTooLarge ? t('fv.copy_too_large', { max: formatBytes(COPY_MAX) }) : t('fv.copy_content')}
                title={copyTooLarge ? t('fv.copy_too_large', { max: formatBytes(COPY_MAX) }) : t('fv.copy_content')}
              >
                {copiedContent ? <Check size={16} /> : <Copy size={16} />}
              </button>
            )}
            {extra}
            {canShare && (
              <button type="button" className="btn btn-plain btn-icon" onClick={share} disabled={sharing || gone || state.loading || !active}
                aria-busy={sharing} aria-label={t('fb.share')} title={t('fb.share')}>
                <Share2 size={16} />
              </button>
            )}
            <DownloadLink device={dev} ep={ep} entry={entry} size={16} className="fv-opt" />
          </>
        )}
        {moreItems.length > 0 && <PopMenu className="btn btn-plain btn-icon" items={moreItems} label={t('fv.more')} />}
        <button type="button" className="btn btn-plain btn-icon fv-close" onClick={close} aria-label={t('fb.close_preview')} title={t('fb.close_preview')}>
          <X size={17} />
        </button>
      </div>
      {goto && <GotoLine max={partial ? null : lastLine} onGo={gotoLine} onClose={() => setGoto(false)} />}
      {gone && <p className="fv-bar fv-bar-warn small">{t('fv.gone')}</p>}
      {!editing && draftHints.length > 0 && (
        <div className="fv-drafts">
          {draftHints.map(draftHint => <div className="fv-bar small" key={draftHint.revision ?? draftHint.at}>
          <span className="grow">{t(draftHint.mtime && doc?.mtime_ms && draftHint.mtime !== doc.mtime_ms ? 'fv.draft_changed' : 'fv.draft', { time: relativeTime(t, draftHint.at) })}</span>
          {draftHints.length > 1 && <span className="ellipsis mono fv-draft-peek">{draftHint.text.trim().slice(0, 90)}</span>}
          <button type="button" className="btn btn-primary btn-sm" onClick={() => startEdit(draftHint)} disabled={!canEdit}>
            {t('fv.draft_restore')}
          </button>
          <button
            type="button"
            className="btn btn-plain btn-sm"
            onClick={() => {
              discardFileDrafts(devKey, entry.path, draftHint);
              setDraftHints(rows => rows.filter(row => row !== draftHint));
            }}
          >
            {t('fv.draft_drop')}
          </button>
          </div>)}
        </div>
      )}
      {conflict && editing && (
        <div className="fv-bar fv-bar-warn small">
          <span className="grow">{t(conflict.kind === 'save' ? 'fv.conflict_save' : conflict.kind === 'restored' ? 'fv.conflict_restored' : 'fv.conflict_external', { name: entry.name })}</span>
          {diskText == null ? (
            <button type="button" className="btn btn-plain btn-sm" onClick={conflictDiff}>
              {t('fv.conflict_diff')}
            </button>
          ) : (
            <button type="button" className="btn btn-plain btn-sm" onClick={() => setComparison(null)}>
              {t('fv.conflict_nodiff')}
            </button>
          )}
          <button type="button" className="btn btn-plain btn-sm" onClick={useDisk} disabled={saving}>
            {t('fv.conflict_disk')}
          </button>
          <button type="button" className="btn btn-primary btn-sm" onClick={keepMine} disabled={saving}>
            {t('fv.conflict_mine')}
          </button>
        </div>
      )}
      {diffOn && canDiff && diskText == null && (
        <div className="fv-bar small">
          <Seg
            value={diffAt}
            onChange={setDiffAt}
            label={t('fv.diff')}
            options={[
              ['first', t('fv.diff_first')],
              ['turn', t('fv.diff_turn')],
            ]}
          />
          <span className="grow muted">
            {!base ? t('fb.loading') : base.error ? errorText(t, base.error.status === 404 && !base.error.params?.path ? { code: 'CLIENT_TOO_OLD' } : base.error) : base.source === 'none' ? t('fv.diff_none') : base.text == null ? t('fv.diff_binary') : (
              <>
                {base.absent ? t('fv.diff_new') : base.source === 'head' ? t('fv.diff_head') : base.label ? t('fv.diff_cp', { label: base.label }) : ''}
                {chunks && (
                  <>
                    {' '}
                    <b className="fv-add">+{chunks.add}</b> <b className="fv-del">−{chunks.del}</b>
                  </>
                )}
              </>
            )}
          </span>
          {chunks?.n > 0 && (
            <>
              <button type="button" className="btn btn-plain btn-icon" onClick={() => cm.current?.prevChunk()} aria-label={t('fv.diff_prev')} title={`${t('fv.diff_prev')} ([)`}>
                <ChevronUp size={16} />
              </button>
              <button type="button" className="btn btn-plain btn-icon" onClick={() => cm.current?.nextChunk()} aria-label={t('fv.diff_next')} title={`${t('fv.diff_next')} (])`}>
                <ChevronDown size={16} />
              </button>
            </>
          )}
        </div>
      )}
      {partial && !follow && !(htmlDoc && showRich) && (
        <div className="fv-bar small">
          <span className="grow muted">
            {doc.line ? t('fv.seg_lines', { from: lineStart, to: lastLine }) : ''} {t('fv.seg_of', { size: formatBytes(doc.size) })}
          </span>
          <button type="button" className="btn btn-plain btn-sm" onClick={() => segment(0)} disabled={doc.offset === 0}>
            {t('fv.seg_start')}
          </button>
          <button type="button" className="btn btn-plain btn-icon" onClick={() => segment(Math.max(0, doc.offset - READ_LEN))} disabled={doc.offset === 0} aria-label={t('fv.seg_prev')} title={t('fv.seg_prev')}>
            <ChevronUp size={16} />
          </button>
          <button type="button" className="btn btn-plain btn-icon" onClick={() => segment(doc.end)} disabled={doc.end >= doc.size} aria-label={t('fv.seg_next')} title={t('fv.seg_next')}>
            <ChevronDown size={16} />
          </button>
          <button type="button" className="btn btn-plain btn-sm" onClick={() => segment(Math.max(0, doc.size - READ_LEN))} disabled={doc.end >= doc.size}>
            {t('fv.seg_end')}
          </button>
        </div>
      )}
      <div className="fb-preview-body" ref={body} data-split={editing && rich === 'md' && !touchUi ? '' : undefined}>
        {state.loading ? (
          <p className="muted small fb-pad">{state.stage ? stageText(t, state.stage) : t('fb.loading')}</p>
        ) : state.error ? (
          <div className="fb-pad small">
            <p style={{ color: 'var(--danger)' }}>{t(`files.err.${state.error.code}`, { defaultValue: errorText(t, state.error) })}</p>
            <button type="button" className="btn btn-ghost btn-sm" onClick={() => setReadAttempt((n) => n + 1)}>{t('devices.retry')}</button>
          </div>
        ) : hex ? (
          <HexView fetchHead={() => fetchRaw(`/fs/head?path=${encodeURIComponent(entry.path)}`, rawOpts)} />
        ) : state.archive ? (
          arcEntry ? (
            <ArchiveEntry key={arcEntry.name} name={arcEntry.name} fetchEntry={(signal) => fetchRaw(`/fs/archive/read?path=${encodeURIComponent(entry.path)}&entry=${encodeURIComponent(arcEntry.name)}`, { ...rawOpts, signal })} onBack={() => setArcEntry(null)} />
          ) : (
            <ArchiveView ops={ops} path={entry.path} onExtracted={(p) => (onOpenPath ? onOpenPath(p, true) : toast(t('fv.arc_done', { path: p })))} readEntry={setArcEntry} />
          )
        ) : state.media ? (
          <Suspense fallback={<p className="muted small fb-pad">{t('fb.loading')}</p>}>
            {active ? <Player key={state.media} src={state.media} name={entry.name} audio={audio} onError={() => setState({ office: 'media_failed' })} /> : <p className="muted small fb-pad">{t('fb.media_paused')}</p>}
          </Suspense>
        ) : image ? (
          <>
            <button type="button" className="fb-img" onClick={() => setZoom(true)} aria-label={t('fb.zoom')}>
              <img src={state.url} alt={entry.name} />
            </button>
            {zoom && <ImageViewer images={[{ url: state.url, name: entry.name }]} onClose={() => setZoom(false)} />}
          </>
        ) : state.pdf ? (
          <PdfView blob={state.pdf} />
        ) : state.office ? (
          <p className="muted small fb-pad">{t(`fb.office_${state.office}`, { size: formatBytes(OFFICE_MAX) })}</p>
        ) : state.view?.url ? (
          <iframe className="fb-pdf" src={state.view.url} title={entry.name} />
        ) : state.view?.docx ? (
          <DocxView buf={state.view.docx} onError={() => setState({ office: 'failed' })} />
        ) : state.view?.pptx ? (
          <PptxView buf={state.view.pptx} onError={() => setState({ office: 'failed' })} />
        ) : state.view?.sheets ? (
          <SheetView sheets={state.view.sheets} />
        ) : state.text == null ? (
          <div className="fb-pad">
            <p className="muted small">{t('fb.binary')}</p>
            {!doc?.legacy && (
              <button type="button" className="btn btn-ghost btn-sm" onClick={() => setHex(true)}>
                <FileCode size={14} aria-hidden="true" /> {t('fv.hex')}
              </button>
            )}
          </div>
        ) : showRich ? (
          rich === 'csv' ? (
            <SheetView sheets={csvSheets} />
          ) : rich === 'html' ? (
            <HtmlView name={entry.name} page={html} size={size} retry={() => setHtmlAttempt((n) => n + 1)} download={triggerDownload} />
          ) : rich === 'json' ? (
            <JsonTree text={state.text} jsonl={!/\.(json|geojson)$/i.test(entry.name)} />
          ) : rich === 'ipynb' ? (
            <Notebook text={state.text} />
          ) : (
            <Markdown text={state.text} imageUrl={mdImage} />
          )
        ) : !showCode ? (
          <pre className="fb-text">{t('fb.empty_file')}</pre>
        ) : (
          <>
            {doc?.legacy && doc.end < doc.size && <p className="muted small fb-pad fb-note">{t('fb.truncated', { size: formatBytes(READ_LEN) })}</p>}
            <Suspense fallback={<pre className={`fb-text ${wrap ? 'fb-wrap' : ''}`}>{state.text}</pre>}>
              <CodeView
                text={editing ? editBase : state.text}
                name={entry.name}
                wrap={wrap}
                focus={follow || editing ? null : relMark}
                editable={editing}
                atEnd={follow}
                onChange={onChange}
                onSave={() => save()}
                onSelect={setSel}
                original={original}
                onChunks={setChunks}
                lineStart={lineStart}
                api={cm}
                keepScroll={keepScroll}
              />
              {consoleHost.Source && <consoleHost.Source cm={cm} device={devKey} path={entry.path} name={entry.name}
                original={original} editing={editing} active={active && !follow && !saving && !partial}
                base={state.text} mtime={doc?.mtime_ms} />}
            </Suspense>
            {editing && rich === 'md' && !touchUi && <MdLive draft={draft} dirty={dirty} imageUrl={mdImage} />}
          </>
        )}
      </div>
      {editing && touchUi && <EditBar api={cm} />}
      {saveAs && <SaveAs path={entry.path} sep={sep} onSave={saveAsPath} onClose={() => setSaveAs(false)} />}
    </div>
  );
}

/** 电脑上编辑 Markdown：右边跟着显示排版效果（停手 0.3 秒刷新一次） */
function MdLive({ draft, dirty, imageUrl }) {
  const [text, setText] = useState(draft.current);
  useEffect(() => {
    const timer = setInterval(() => setText((x) => (x === draft.current ? x : draft.current)), 300);
    return () => clearInterval(timer);
  }, [draft]);
  void dirty;
  return (
    <div className="fv-md-live">
      <Markdown text={text} imageUrl={imageUrl} />
    </div>
  );
}
