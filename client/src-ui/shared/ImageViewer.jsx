// 页面里看大图（yet-another-react-lightbox）：缩放（滚轮、双击、双指）、拖动、左右切换、下载。对话里所有点开图片的地方都用它，
// 不开新窗口、新标签页。
import { useEffect, useMemo, useState } from 'react';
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
function useSrcs(urls) {
  const api = (u) => typeof u === 'string' && u.startsWith('/') && !u.startsWith('/api/');
  const plain = plainLinksWork();
  const [got, setGot] = useState({});
  useEffect(() => {
    setGot({});
    if (plain) return undefined;
    const scope = previewUrls();
    for (const u of new Set(urls.filter(api))) {
      fetchRaw(u, { signal: scope.signal })
        .then((r) => r.blob())
        .then((b) => {
          const src = scope.create(b);
          if (src) setGot((g) => ({ ...g, [u]: src }));
        })
        .catch(() => !scope.signal.aborted && setGot((g) => ({ ...g, [u]: null })));
    }
    return scope.dispose;
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 按地址内容比较
  }, [plain, urls.join('\n')]);
  return urls.map((u) => (!api(u) ? u : plain ? `/api${u}` : got[u]));
}

/**
 * `images`：[{ url, name? }]，url 是接口路径（`/instances/…`）或能直接显示的地址；`index` 先看哪张；`onClose` 关掉。
 * 有名字的能下载。
 */
export default function ImageViewer({ images, index = 0, onClose }) {
  // 返回键关掉看大图（docs/REMOTE_UX_2026-11-07.md §7）
  useLayer(true, onClose);
  const srcs = useSrcs(images.map((i) => i.url));
  const { t } = useTranslation();
  const toast = useToast();
  const slides = useMemo(() => images.map(({ name }, i) => {
    const src = srcs[i];
    // 远程请求还没返回时没有图片地址，不能让浏览器尝试解码占位符。
    if (src === undefined) return { type: 'loading', download: false };
    if (!src) return { type: 'error', download: false };
    return { src, alt: name ?? '', download: name ? { url: src, filename: name } : false };
  }), [images, srcs]);
  // 其他图片取回后 slides 会更新，保留用户已经切到的那一张。
  const [current, setCurrent] = useState(index);
  const loading = () => <LoaderCircle className="spin" size={36} color="white" role="status" aria-label={t('common.loading')} />;
  // Esc 只关看图，不让对话页拿去做别的（比如停下当前这一轮）
  useEffect(() => {
    const key = (e) => {
      if (e.key !== 'Escape') return;
      e.preventDefault();
      e.stopPropagation();
      onClose();
    };
    window.addEventListener('keydown', key, true);
    return () => window.removeEventListener('keydown', key, true);
  }, [onClose]);
  const many = images.length > 1;
  return (
    <Lightbox
      open
      close={onClose}
      index={Math.min(current, slides.length - 1)}
      on={{ view: ({ index }) => setCurrent(index) }}
      slides={slides}
      plugins={[Zoom, Download, ...(many ? [Counter] : [])]}
      carousel={{ finite: !many, preload: 1 }}
      controller={{ closeOnBackdropClick: true, closeOnPullDown: true }}
      zoom={{ maxZoomPixelRatio: 4, scrollToZoom: true }}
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
