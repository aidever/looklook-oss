// 页面里看大图（yet-another-react-lightbox）：缩放（滚轮、双击、双指）、拖动、左右切换、下载。对话里所有点开图片的地方都用它，
// 不开新窗口、新标签页。
import { useEffect, useMemo, useRef, useState } from 'react';
import { LoaderCircle } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import Lightbox, { ErrorIcon } from 'yet-another-react-lightbox';
import Counter from 'yet-another-react-lightbox/plugins/counter';
import Download from 'yet-another-react-lightbox/plugins/download';
import Zoom from 'yet-another-react-lightbox/plugins/zoom';
import 'yet-another-react-lightbox/styles.css';
import 'yet-another-react-lightbox/plugins/counter.css';
import { fetchRaw, plainLinksWork, rtcMode, saveViaFrame } from './api.js';
import { managedDownloads, saveExport, startAppDownload } from './DownloadManager.jsx';
import { errorText } from './i18n.js';
import { useToast } from './ui.jsx';
import { previewUrls } from './previewUrls.js';
import { useLayer } from './layers.js';

/** 接口路径（`/instances/…`，不带 `/api`）：本机直接用地址，远程（经 WebRTC 转发、多台电脑）先取成 blob。其他地址原样用 */
function useSrcs(urls, current) {
  const api = (u) => typeof u === 'string' && u.startsWith('/') && !u.startsWith('/api/');
  const plain = plainLinksWork();
  const cache = useRef(new Map());
  const [got, setGot] = useState(new Map());
  useEffect(() => {
    const entries = cache.current;
    return () => {
      for (const scope of entries.values()) scope.dispose();
      entries.clear();
    };
  }, []);
  // 与轮播的 preload: 1 一致，翻页时保留重叠的请求，不下载整段会话。
  const n = urls.length;
  const prev = urls[(current + n - 1) % n];
  const next = urls[(current + 1) % n];
  const active = urls[current];
  useEffect(() => {
    const entries = cache.current;
    if (plain && !entries.size) return;
    const wanted = new Set(plain ? [] : [active, next, prev].filter(api));
    for (const [url, scope] of entries) {
      if (wanted.has(url)) continue;
      scope.dispose();
      entries.delete(url);
    }
    const update = () => setGot(new Map(Array.from(entries, ([url, scope]) => [url, scope.src])));
    for (const url of wanted) {
      if (entries.has(url)) continue;
      const scope = previewUrls();
      entries.set(url, scope);
      fetchRaw(url, { signal: scope.signal })
        .then((r) => r.blob())
        .then((blob) => scope.create(blob))
        .catch(() => null)
        .then((src) => {
          if (scope.signal.aborted) return;
          scope.src = src;
          update();
        });
    }
    update();
  }, [plain, active, next, prev]);
  return urls.map((u) => (!api(u) ? u : plain ? `/api${u}` : got.get(u)));
}

/**
 * `images`：[{ url, name? }]，url 是接口路径（`/instances/…`）或能直接显示的地址；`index` 先看哪张；`onClose` 关掉。
 * 有名字的能下载。
 */
export default function ImageViewer({ images, index = 0, onClose }) {
  // 返回键关掉看大图（docs/REMOTE_UX_2026-11-07.md §7）
  useLayer(true, onClose);
  const [current, setCurrent] = useState(index);
  const controller = useRef(null);
  const zoom = useRef(null);
  const many = images.length > 1;
  const srcs = useSrcs(images.map((i) => i.url), current);
  const { t } = useTranslation();
  const toast = useToast();
  const slides = useMemo(() => images.map(({ name }, i) => {
    const src = srcs[i];
    // 远程请求还没返回时没有图片地址，不能让浏览器尝试解码占位符。
    if (src === undefined) return { type: 'loading', download: false };
    if (!src) return { type: 'error', download: false };
    return { src, alt: name ?? '', download: name ? { url: src, filename: name } : false };
  }), [images, srcs]);
  const loading = () => <LoaderCircle className="spin" size={36} color="white" role="status" aria-label={t('common.loading')} />;
  // Esc 只关看图，不让对话页拿去做别的（比如停下当前这一轮）
  useEffect(() => {
    const key = (e) => {
      // 左右键和滑动由灯箱处理。放大后四个方向都留给 Zoom 平移。
      if (many && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
        if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || e.isComposing || zoom.current?.zoom > 1) return;
        e.preventDefault();
        e.stopPropagation();
        if (e.key === 'ArrowUp') controller.current?.prev();
        else controller.current?.next();
        return;
      }
      if (e.key !== 'Escape') return;
      e.preventDefault();
      e.stopPropagation();
      onClose();
    };
    window.addEventListener('keydown', key, true);
    return () => window.removeEventListener('keydown', key, true);
  }, [many, onClose]);
  return (
    <Lightbox
      open
      close={onClose}
      index={Math.min(current, slides.length - 1)}
      on={{ view: ({ index }) => setCurrent(index) }}
      slides={slides}
      plugins={[Zoom, Download, ...(many ? [Counter] : [])]}
      carousel={{ finite: !many, preload: 1 }}
      controller={{ ref: controller, closeOnBackdropClick: true, closeOnPullDown: true }}
      zoom={{ ref: zoom, maxZoomPixelRatio: 4, scrollToZoom: true }}
      render={{
        ...(!many && { buttonPrev: () => null, buttonNext: () => null }),
        iconLoading: loading,
        slide: ({ slide }) => {
          if (slide.type === 'loading') return loading();
          if (slide.type === 'error') return <ErrorIcon className="yarl__icon yarl__slide_error" />;
          return undefined;
        },
      }}
      download={{
        // 远程打开时普通链接会变成顶层导航：经 iframe 下载（见 api.js saveViaFrame）
        download: async ({ slide, saveAs }) => {
          const url = typeof slide.download === 'object' ? slide.download.url : slide.src;
          const filename = slide.download?.filename;
          if (managedDownloads && (url.startsWith('/api/') || url.startsWith('blob:') || url.startsWith('data:'))) {
            try {
              if (url.startsWith('/api/')) await startAppDownload(url, { filename });
              else saveExport(await (await fetch(url)).blob(), filename);
              // Release Lightbox's focus trap before interacting with the download dialog.
              onClose();
            } catch (e) { toast(errorText(t, e), 'error'); }
          } else if (rtcMode && url.startsWith('/api/')) saveViaFrame(url);
          else saveAs(url, filename);
        },
      }}
      styles={{ container: { backgroundColor: 'rgba(0, 0, 0, .88)' } }}
    />
  );
}
