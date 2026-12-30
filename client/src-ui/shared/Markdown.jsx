// Markdown 预览（“文件”页、终端的“文件”标签）。文件来自用户的电脑，内容不可信：
// marked 转成 HTML 后用 DOMPurify 清洗（去掉脚本、事件属性、iframe、表单等），再放进管理台。
// 两个库按需加载，不进首屏的包。外部链接在新标签页打开；相对路径的图片交给调用方换成这台电脑上的文件地址。
import { memo, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { fetchRaw, plainLinksWork } from './api.js';
import { localFileRef, pendingLocalPath } from './chat.js';
import { copyText, showManualCopy } from './chatCopy.js';
import { createMarked, prepareStreamingMarkdown, splitSettledMarkdownPrefix } from './markdown.js';
import MermaidViewer from './MermaidViewer.jsx';

export const isMarkdown = (name) => /\.(md|markdown|mdx|mdown|mkd)$/i.test(name ?? '');

let libs = null;
const load = () => {
  libs ??= Promise.all([import('marked'), import('dompurify')]).then(([m, d]) => ({ marked: createMarked(m.Marked), purify: d.default }));
  return libs;
};

const EXTERNAL = /^(https?:|mailto:)/i;

// ```mermaid 代码块画成图（mermaid 按需加载，几 MB，不进首屏）。securityLevel strict：图里的文字当纯文本，不执行脚本、
// 不能点链接跳走。同一段源码画过就复用（对话还在输出时整段 Markdown 会反复重画）；画不出来（还没写完、写错了）就显示源码
let mermaidLib = null;
let mermaidSeq = 0;
const mermaidCache = new Map();
const darkScheme = () => window.matchMedia?.('(prefers-color-scheme: dark)').matches === true;
async function renderMermaid(src) {
  const dark = darkScheme();
  const key = `${dark ? 'd' : 'l'}:${src}`;
  if (mermaidCache.has(key)) return mermaidCache.get(key);
  mermaidLib ??= import('mermaid').then((m) => m.default);
  const mermaid = await mermaidLib;
  mermaid.initialize({ startOnLoad: false, securityLevel: 'strict', theme: dark ? 'dark' : 'default', fontFamily: 'inherit' });
  const job = mermaid
    .parse(src, { suppressErrors: true })
    .then((ok) => (ok ? mermaid.render(`md-mermaid-${++mermaidSeq}`, src).then((r) => r.svg) : null))
    .catch(() => null);
  mermaidCache.set(key, job);
  if (mermaidCache.size > 200) mermaidCache.delete(mermaidCache.keys().next().value);
  return job;
}

/** 文章里的 mermaid 代码块换成图；代码块还留着（“源码”切换着看、复制） */
async function drawMermaid(root, alive) {
  for (const box of root.querySelectorAll('.md-code[data-lang="mermaid"]:not([data-drawn])')) {
    const pre = box.querySelector('pre');
    const src = pre?.textContent ?? '';
    if (!src.trim()) continue;
    const svg = await renderMermaid(src);
    if (!alive() || !svg || !box.isConnected) continue;
    box.dataset.drawn = '';
    const fig = document.createElement('div');
    fig.className = 'md-mermaid';
    fig.innerHTML = svg;
    box.append(fig);
  }
}

// 代码块右上角的复制按钮（清洗之后才加上，按钮本身不来自文件）。图标是 lucide 的 copy / check
// mermaid 图右上角的放大（lucide maximize-2）
const ZOOM_SVG = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7"/></svg>';
const COPY_SVG = '<svg class="md-copy-i" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="8" y="8" width="14" height="14" rx="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/></svg><svg class="md-copy-ok" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5"/></svg>';

function addCopyButtons(root, label, zoomLabel) {
  for (const pre of root.querySelectorAll('pre')) {
    const box = document.createElement('div');
    box.className = 'md-code';
    const lang = /language-([\w+#.-]+)/.exec(pre.querySelector('code')?.className ?? '')?.[1];
    if (lang) box.dataset.lang = lang.toLowerCase();
    pre.replaceWith(box);
    box.append(pre);
    const bar = document.createElement('div');
    bar.className = 'md-code-bar';
    if (lang) {
      const tag = document.createElement('span');
      tag.className = 'md-code-lang';
      tag.textContent = lang;
      bar.append(tag);
    }
    if (lang?.toLowerCase() === 'mermaid') {
      const src = document.createElement('button');
      src.type = 'button';
      src.className = 'md-src';
      src.textContent = '</>';
      src.setAttribute('aria-label', 'source');
      src.setAttribute('title', 'source');
      bar.append(src);
      const zoom = document.createElement('button');
      zoom.type = 'button';
      zoom.className = 'md-zoom';
      zoom.setAttribute('aria-label', zoomLabel);
      zoom.setAttribute('title', zoomLabel);
      zoom.innerHTML = ZOOM_SVG;
      bar.append(zoom);
    }
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'md-copy';
    btn.setAttribute('aria-label', label);
    btn.setAttribute('title', label);
    btn.innerHTML = COPY_SVG;
    bar.append(btn);
    box.prepend(bar);
  }
}

/** 表格包一层横向滚动容器（避免 table display:block 撑不满或右侧留白），并按列内容长度给列设最小宽或防折行，防止窄屏或宽列把短列/中文列压成一字一行 */
function wrapTables(root) {
  for (const table of root.querySelectorAll('table')) {
    if (table.parentElement?.classList.contains('md-table')) continue;
    const head = table.tHead?.rows[0]?.cells ?? table.rows[0]?.cells;
    if (head && head.length >= 3) {
      const maxLen = new Array(head.length).fill(0);
      for (const row of table.rows) {
        if (row.cells.length !== head.length) continue;
        for (let i = 0; i < row.cells.length; i++) {
          const len = (row.cells[i].textContent ?? '').trim().length;
          if (len > maxLen[i]) maxLen[i] = len;
        }
      }
      for (let i = 0; i < head.length; i++) {
        if (maxLen[i] >= 36) head[i].dataset.w = 'l';
        else if (maxLen[i] >= 18) head[i].dataset.w = 'm';
        else if (maxLen[i] >= 7) head[i].dataset.w = 's';
        else if (maxLen[i] > 0) {
          // 极短列（状态、端口、序号等）：单元格不折行，避免“已完成”被压成一字一行
          for (const row of table.rows) {
            if (row.cells.length === head.length && row.cells[i].tagName === 'TD') {
              row.cells[i].dataset.w = 'xs';
            }
          }
        }
      }
    }
    const box = document.createElement('div');
    box.className = 'md-table';
    table.replaceWith(box);
    box.append(table);
  }
}

/** 点了代码块的复制：复制这个代码块的文字，按钮变成对勾 1.5 秒 */
async function onCopyClick(e) {
  const toggle = e.target.closest?.('.md-src');
  if (toggle) {
    e.preventDefault();
    const box = toggle.closest('.md-code');
    if (box) box.toggleAttribute('data-src');
    return;
  }
  const btn = e.target.closest?.('.md-copy');
  if (!btn) return;
  e.preventDefault();
  const pre = btn.closest('.md-code')?.querySelector('pre');
  if (!pre) return;
  const text = pre.textContent.replace(/\n$/, '');
  if (await copyText(text)) {
    btn.dataset.done = '';
    setTimeout(() => delete btn.dataset.done, 1500);
  } else {
    showManualCopy(text);
  }
}

const SAFE_IMAGE = /^(https?:|data:image\/(png|jpe?g|gif|webp);)/i;

/** 文字里出现 links 里的写法（本机文件路径）就换成链接，在新标签页打开；已经在链接里的不动 */
function linkify(root, links) {
  const keys = Object.keys(links).sort((a, b) => b.length - a.length);
  if (!keys.length) return;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const nodes = [];
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    if (!n.parentElement?.closest('a') && keys.some((k) => n.data.includes(k))) nodes.push(n);
  }
  for (const node of nodes) {
    const frag = document.createDocumentFragment();
    let rest = node.data;
    while (rest) {
      let at = -1;
      let key = null;
      for (const k of keys) {
        const i = rest.indexOf(k);
        if (i >= 0 && (at < 0 || i < at)) [at, key] = [i, k];
      }
      if (at < 0) {
        frag.append(rest);
        break;
      }
      if (at > 0) frag.append(rest.slice(0, at));
      const a = document.createElement('a');
      a.setAttribute('href', links[key]);
      a.setAttribute('target', '_blank');
      a.setAttribute('rel', 'noopener noreferrer');
      a.className = 'md-file';
      a.textContent = key;
      frag.append(a);
      rest = rest.slice(at + key.length);
    }
    node.replaceWith(frag);
  }
}

const fileHref = (fileUrl, path, from, to) => `${fileUrl(path)}${from ? `&line=${from}&to=${to || from}` : ''}`;

function applyFileLinkAttrs(node, href) {
  node.setAttribute('href', href);
  node.setAttribute('class', 'md-file');
  // 要下载的（PDF 等）直接下载，不开新标签页；能看的在新标签页里打开
  if (href.includes('&download=1') || /^\/api\/instances\/[^/]+\/download\?/.test(href)) {
    node.setAttribute('download', '');
  } else {
    node.setAttribute('target', '_blank');
    node.setAttribute('rel', 'noopener noreferrer');
  }
}

// 在 HTML 插入前就占位，避免远程取文件、解析路径时露出无 src 的破图。
function prepareImages(doc, loading) {
  for (const img of doc.querySelectorAll('img')) {
    if (!img.getAttribute('src') && !img.getAttribute('data-api-src')?.startsWith('/api/') && !img.getAttribute('data-local-src')) {
      img.replaceWith(img.alt);
      continue;
    }
    const spinner = document.createElement('span');
    spinner.className = 'md-image-spinner spin';
    spinner.setAttribute('role', 'status');
    spinner.setAttribute('aria-label', loading);
    img.classList.add('md-image-loading');
    img.before(spinner);
  }
}

function finishImage(img, loaded) {
  if (!img.classList.contains('md-image-loading')) return;
  const spinner = img.previousElementSibling;
  if (spinner?.classList.contains('md-image-spinner')) spinner.remove();
  if (loaded) img.classList.remove('md-image-loading');
  else img.replaceWith(img.alt);
}

function loadApiImage(img, apiSrc, alive, blobUrls) {
  return fetchRaw(apiSrc.slice(4))
    .then((r) => r.blob())
    .then((blob) => {
      if (!alive() || !img.isConnected) return;
      const url = URL.createObjectURL(blob);
      blobUrls.push(url);
      img.setAttribute('src', url);
    })
    .catch(() => {
      if (alive()) finishImage(img, false);
    });
}

/**
 * text：Markdown 原文；imageUrl(相对路径) → 图片地址（没有时相对路径的图片不显示）；
 * links：{ 文字里的写法: 地址 }，对话里提到的本机文件变成可以点开的链接；
 * fileUrl(绝对路径) → 地址：其他指向这台电脑上文件的链接也能点开（对话页传，“文件”页不传）；
 * cwd：会话工作目录，用来解析回复里的相对路径链接和图片；
 * paths：{ resolve, href, outside }，正文里提到的、真的存在的文件路径换成链接（files/pathLinks.js，对话页传）。
 */
const MarkdownBlock = memo(function MarkdownBlock({ text, showSourceWhileLoading = false, streaming = false, imageUrl, links, fileUrl, paths, cwd }) {
  const { t } = useTranslation();
  const [html, setHtml] = useState(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let alive = true;
    const plain = plainLinksWork();
    load()
      .then(({ marked, purify }) => {
        const source = streaming ? prepareStreamingMarkdown(text) : text;
        const raw = marked.parse(source, { async: false });
        // 指向这台电脑上文件的链接（例如 Codex 写的 [下载 PDF](F:/out/a.pdf)）：是这段对话产出的文件就换成它的地址。
        // 要在清洗之前换：`F:/…` 会被当成不认识的协议去掉
        purify.addHook('beforeSanitizeAttributes', (node) => {
          // 回复里插的本机截图（`![验收](/Users/a/shot.png)`、相对路径、`~/…`）：换成文件地址，不然只剩替代文字
          if (node.tagName === 'IMG' && fileUrl) {
            const src = node.getAttribute('src');
            const ref = localFileRef(src, cwd);
            if (ref) {
              node.setAttribute('src', fileUrl(ref.path));
              node.setAttribute('data-file', '1');
            } else if (paths) {
              const pend = pendingLocalPath(src);
              if (pend) node.setAttribute('data-local-src', pend.path);
            }
            return;
          }
          if (node.tagName !== 'A' || !(links || fileUrl)) return;
          const href = node.getAttribute('href') ?? '';
          let rawHref = href;
          try {
            rawHref = decodeURI(href);
          } catch {
            /* 不是合法的转义，按原样比 */
          }
          const ref = fileUrl ? localFileRef(href, cwd) : null;
          const to = links?.[rawHref] ?? links?.[rawHref.replace(/^file:\/\/\/?/i, '')] ?? (ref ? fileHref(fileUrl, ref.path, ref.from, ref.to) : null);
          if (to) {
            node.setAttribute('href', to);
            node.setAttribute('data-file', '1');
          } else if (fileUrl && paths) {
            const pend = pendingLocalPath(href);
            if (pend) {
              node.setAttribute('data-local-href', pend.path);
              if (pend.from) {
                node.setAttribute('data-local-line', String(pend.from));
                node.setAttribute('data-local-to', String(pend.to || pend.from));
              }
            }
          }
        });
        purify.addHook('afterSanitizeAttributes', (node) => {
          if (node.tagName === 'A') {
            const href = node.getAttribute('href') ?? '';
            if (node.getAttribute('data-file') === '1' && href.startsWith('/api/')) {
              node.removeAttribute('data-file');
              applyFileLinkAttrs(node, href);
            } else if (EXTERNAL.test(href)) {
              node.setAttribute('target', '_blank');
              node.setAttribute('rel', 'noopener noreferrer');
            } else if (!href.startsWith('#')) {
              // 指向这台电脑上其他文件的相对链接：在管理台里打不开，只保留文字（对话产出的文件已在清洗前换成了地址）
              node.removeAttribute('href');
            }
          } else if (node.tagName === 'IMG') {
            const src = node.getAttribute('src') ?? '';
            if (node.getAttribute('data-file') === '1' && src.startsWith('/api/')) {
              node.removeAttribute('data-file');
              node.setAttribute('loading', 'lazy');
              // 远程/多设备模式（!plainLinksWork）下普通 <img> 带不了设备鉴权或 WebRTC 通道，改由 effect 用 fetchRaw 取成 blob
              if (!plain) {
                node.setAttribute('data-api-src', src);
                node.removeAttribute('src');
              }
              return;
            }
            if (node.hasAttribute('data-local-src')) {
              node.removeAttribute('src');
              node.setAttribute('loading', 'lazy');
              return;
            }
            if (SAFE_IMAGE.test(src)) return;
            const local = src && !/^[a-z][a-z0-9+.-]*:/i.test(src) && imageUrl ? imageUrl(decodeURI(src.split(/[?#]/)[0])) : null;
            if (local) node.setAttribute('src', local);
            else node.removeAttribute('src');
            node.setAttribute('loading', 'lazy');
          }
        });
        let doc;
        try {
          doc = purify.sanitize(raw, { FORBID_TAGS: ['style', 'form', 'button', 'textarea', 'select', 'iframe', 'object', 'embed'], FORBID_ATTR: ['style'], RETURN_DOM_FRAGMENT: true });
        } finally {
          purify.removeHook('afterSanitizeAttributes');
          purify.removeHook('beforeSanitizeAttributes');
        }
        // 只留任务列表的勾选框（- [x]），而且只读
        for (const el of doc.querySelectorAll('input')) {
          if (el.getAttribute('type') === 'checkbox') el.setAttribute('disabled', '');
          else el.remove();
        }
        if (links) linkify(doc, links);
        prepareImages(doc, t('fb.loading'));
        wrapTables(doc);
        addCopyButtons(doc, t('action.copy'), t('mermaid.zoom'));
        const box = document.createElement('div');
        box.appendChild(doc);
        if (alive) {
          setFailed(false);
          setHtml(box.innerHTML);
        }
      })
      .catch(() => alive && setFailed(true));
    return () => {
      alive = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- t 只用于按钮的文字
  }, [text, streaming, links, fileUrl, cwd, imageUrl, paths]);
  const ref = useRef(null);
  // 点 mermaid 图（或它右上角的放大）：整屏看大图。图是 drawMermaid 画好的 svg，源码在代码块里
  const [big, setBig] = useState(null);
  const onClick = (e) => {
    const zoom = e.target.closest?.('.md-zoom, .md-mermaid');
    if (!zoom) {
      onCopyClick(e);
      return;
    }
    e.preventDefault();
    const box = zoom.closest('.md-code');
    const svg = box?.querySelector('.md-mermaid svg');
    if (svg) setBig({ svg: svg.outerHTML, src: box.querySelector('pre')?.textContent ?? '' });
  };
  useEffect(() => {
    // 流式输出中的末尾块可能包含未写完的 mermaid 代码块，等该段定型（进 settled）或流结束后再渲染
    if (streaming) return undefined;
    const root = ref.current;
    if (!root || html == null || !root.querySelector('.md-code[data-lang="mermaid"]')) return undefined;
    let alive = true;
    drawMermaid(root, () => alive).catch(() => {});
    return () => {
      alive = false;
    };
  }, [html, streaming]);
  // 远程/多设备模式下（!plainLinksWork）加载回复里的本机图片：通过 fetchRaw 取成 blob 显示
  useEffect(() => {
    const root = ref.current;
    if (!root || html == null) return undefined;
    // 缓存命中时 load/error 可能已经触发。无 src 的图片 complete 也为 true。
    for (const img of root.querySelectorAll('img.md-image-loading[src]')) {
      if (img.complete) finishImage(img, img.naturalWidth > 0);
    }
    const imgs = [...root.querySelectorAll('img[data-api-src]')];
    if (!imgs.length) return undefined;
    let alive = true;
    const blobUrls = [];
    for (const img of imgs) {
      const apiSrc = img.getAttribute('data-api-src');
      if (apiSrc?.startsWith('/api/')) loadApiImage(img, apiSrc, () => alive, blobUrls);
    }
    return () => {
      alive = false;
      for (const u of blobUrls) URL.revokeObjectURL(u);
    };
  }, [html]);
  // 正文里的文件路径 + 需要后端展开的 ~/、相对路径链接和图片（问过电脑存在的换成链接/地址）
  useEffect(() => {
    if (streaming) return undefined;
    const root = ref.current;
    if (!root || html == null || !paths) return undefined;
    let alive = true;
    const blobUrls = [];
    const pendingLinks = fileUrl ? [...root.querySelectorAll('a[data-local-href]')] : [];
    const pendingImgs = fileUrl ? [...root.querySelectorAll('img[data-local-src]')] : [];
    if (pendingLinks.length || pendingImgs.length) {
      const ask = [...new Set([...pendingLinks.map((a) => a.getAttribute('data-local-href')), ...pendingImgs.map((i) => i.getAttribute('data-local-src'))].filter(Boolean))];
      paths
        .resolve(ask)
        .then((hits) => {
          if (!alive) return;
          for (const a of pendingLinks) {
            if (!a.isConnected) continue;
            const rawPath = a.getAttribute('data-local-href');
            const hit = rawPath && hits?.[rawPath];
            if (!hit || hit.dir) continue;
            const line = Number(a.getAttribute('data-local-line')) || 0;
            const to = Number(a.getAttribute('data-local-to')) || line;
            const href = fileHref(fileUrl, hit.path, line, to);
            if (href.startsWith('/api/')) {
              applyFileLinkAttrs(a, href);
              a.setAttribute('title', hit.path);
              a.removeAttribute('data-local-href');
              a.removeAttribute('data-local-line');
              a.removeAttribute('data-local-to');
            }
          }
          const plain = plainLinksWork();
          for (const img of pendingImgs) {
            if (!img.isConnected) continue;
            const rawPath = img.getAttribute('data-local-src');
            const hit = rawPath && hits?.[rawPath];
            const url = hit && !hit.dir && fileUrl(hit.path);
            if (!url || !url.startsWith('/api/')) {
              finishImage(img, false);
              continue;
            }
            img.removeAttribute('data-local-src');
            if (plain) img.setAttribute('src', url);
            else {
              img.setAttribute('data-api-src', url);
              loadApiImage(img, url, () => alive, blobUrls);
            }
          }
        })
        .catch(() => {
          if (alive) for (const img of pendingImgs) if (img.hasAttribute('data-local-src')) finishImage(img, false);
        });
    }
    import('../files/pathLinks.js').then(({ linkPaths }) => alive && linkPaths(root, { ...paths, alive: () => alive })).catch(() => {});
    return () => {
      alive = false;
      for (const u of blobUrls) URL.revokeObjectURL(u);
    };
  }, [html, paths, fileUrl, streaming]);
  if (failed) return <pre className="fb-text fb-wrap">{text}</pre>;
  // 对话从实时预览切到正式消息时，避免整段正文缩成一行加载提示。
  if (html == null && showSourceWhileLoading) return <div className="md" style={{ whiteSpace: 'pre-wrap' }}>{text}</div>;
  if (html == null) return <p className="muted small fb-pad">{t('fb.loading')}</p>;
  if (html === '') return null;
  // eslint-disable-next-line react/no-danger -- 已用 DOMPurify 清洗
  return (
    <>
      <article
        ref={ref}
        className="md"
        onClick={onClick}
        onLoadCapture={(e) => finishImage(e.target, true)}
        onErrorCapture={(e) => finishImage(e.target, false)}
        dangerouslySetInnerHTML={{ __html: html }}
      />
      {big && <MermaidViewer svg={big.svg} src={big.src} onClose={() => setBig(null)} />}
    </>
  );
});

/**
 * text：Markdown 原文；imageUrl(相对路径) → 图片地址（没有时相对路径的图片不显示）；
 * links：{ 文字里的写法: 地址 }，对话里提到的本机文件变成可以点开的链接；
 * fileUrl(绝对路径) → 地址：其他指向这台电脑上文件的链接也能点开（对话页传，“文件”页不传）；
 * cwd：会话工作目录，用来解析回复里的相对路径链接和图片；
 * paths：{ resolve, href, outside }，正文里提到的、真的存在的文件路径换成链接（files/pathLinks.js，对话页传）；
 * streaming：是否为流式预览，开启后按顶层空行把已定型前缀与末尾活跃块拆开缓存，避免每个 token 全文重解析。
 */
const Markdown = memo(function Markdown({ text, showSourceWhileLoading = false, streaming = false, imageUrl, links, fileUrl, paths, cwd }) {
  const split = useMemo(() => (streaming ? splitSettledMarkdownPrefix(text) : null), [streaming, text]);
  const firstText = split?.settled || text;
  const firstStreaming = Boolean(!split?.settled && streaming);
  return (
    <>
      <MarkdownBlock key="settled" text={firstText} showSourceWhileLoading={showSourceWhileLoading} streaming={firstStreaming} imageUrl={imageUrl} links={links} fileUrl={fileUrl} paths={paths} cwd={cwd} />
      {split?.settled && (
        <MarkdownBlock key="tail" text={split.tail} showSourceWhileLoading={showSourceWhileLoading} streaming imageUrl={imageUrl} links={links} fileUrl={fileUrl} paths={paths} cwd={cwd} />
      )}
    </>
  );
});

export default Markdown;
