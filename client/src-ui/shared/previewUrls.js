import { useLayoutEffect, useMemo, useRef, useState } from 'react';

// 一个预览生命周期拥有一组 URL。即使传输层没有响应 abort，迟到的字节也不能再生成地址。
// 转换器可能在异步返回之前就创建好 URL，所以接管时也要检查一次。
export function previewUrls() {
  const ac = new AbortController();
  const urls = new Set();
  const adopt = (url) => {
    if (!url) return null;
    if (ac.signal.aborted) {
      URL.revokeObjectURL(url);
      return null;
    }
    urls.add(url);
    return url;
  };
  return {
    signal: ac.signal,
    adopt,
    create: (blob) => ac.signal.aborted ? null : adopt(URL.createObjectURL(blob)),
    dispose() {
      ac.abort();
      for (const url of urls) URL.revokeObjectURL(url);
      urls.clear();
    },
  };
}

// 输入框、草稿、“刚发出”各自持有预览。传递 Blob 而不是借用另一个组件的 URL：
// URL 只在组件实际挂载后创建，不在 render、state updater 或异步发送回调里创建。
export function usePreviewUrls(sources) {
  const cache = useRef(new Map());
  const [urls, setUrls] = useState(() => new Map());
  useLayoutEffect(() => {
    const current = cache.current;
    return () => {
      for (const url of current.values()) URL.revokeObjectURL(url);
      current.clear();
    };
  }, []);
  useLayoutEffect(() => {
    // 上传状态或列表顺序变化时不要重新生成所有缩略图。
    const current = cache.current;
    const wanted = new Set(sources.filter((s) => s instanceof Blob));
    let changed = false;
    for (const [blob, url] of current) {
      if (wanted.has(blob)) continue;
      current.delete(blob);
      URL.revokeObjectURL(url);
      changed = true;
    }
    for (const blob of wanted) {
      if (current.has(blob)) continue;
      current.set(blob, URL.createObjectURL(blob));
      changed = true;
    }
    if (changed) setUrls(new Map(current));
  }, [sources]);
  return useMemo(() => sources.map((s) => s instanceof Blob ? urls.get(s) : s), [sources, urls]);
}
