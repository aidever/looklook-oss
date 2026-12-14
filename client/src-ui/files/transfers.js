// 每个目录独立返回；同一路径总按项目顺序归属，不按网络返回顺序。
export function searchRoots(ops, roots, words, hidden, publish, timeout = 15000) {
  const targets = roots.slice(0, 6);
  const results = new Map();
  const controller = new AbortController();
  const { signal } = controller;
  const last = words.toLowerCase().split(/\s+/).pop();
  function update() {
    const all = targets.map((_, i) => results.get(i)).filter(Boolean);
    const done = all.length === targets.length;
    if (done) clearTimeout(timer);
    const seen = new Set();
    const items = all
      .flatMap((r) => r.items.map((h) => ({ ...h, root: r.root })))
      .filter((h) => !seen.has(h.path) && seen.add(h.path))
      .sort((a, b) => Number(!a.name.toLowerCase().startsWith(last)) - Number(!b.name.toLowerCase().startsWith(last)) || a.path.length - b.path.length);
    const failures = all.filter((r) => r.error);
    publish({
      items: items.slice(0, 200),
      loading: !done,
      truncated: items.length > 200 || all.some((r) => r.truncated),
      error: failures.length === targets.length ? failures[0].error : null,
      partial: done && failures.length < targets.length ? failures.length : 0,
    });
  }
  // 还要覆盖排队和卡在响应体的情况；超时保留已返回的目录，换关键词则丢弃整轮。
  const timer = setTimeout(() => {
    controller.abort();
    targets.forEach((root, i) => {
      if (!results.has(i)) results.set(i, { root, items: [], error: { timedOut: true } });
    });
    update();
  }, timeout);
  targets.forEach(async (root, i) => {
    try {
      const r = await ops.get(`/fs/search?root=${encodeURIComponent(root)}&q=${encodeURIComponent(words)}&hidden=${hidden ? 1 : 0}`, { signal });
      if (!Array.isArray(r?.items)) throw new Error('Invalid search results');
      results.set(i, { ...r, root });
    } catch (error) {
      results.set(i, { root, items: [], error });
    }
    if (!signal.aborted) update();
  });
  return () => {
    clearTimeout(timer);
    controller.abort();
  };
}

// 仅多电脑、不能交给原生下载的路径。浏览器能选保存位置就逐块写盘，否则只在内存里接小包。
export const ZIP_MEMORY_LIMIT = 64 * 1024 * 1024;
export class ZipMemoryLimitError extends Error {}

export async function receiveZip(response, signal, progress, handle = null) {
  const size = Number(response.headers.get('content-length'));
  const total = !response.headers.has('content-encoding') && Number.isSafeInteger(size) && size > 0 ? size : null;
  // 不支持流的浏览器无法校验实际字节数，不能退回无限制的 response.blob()。
  if (!response.body?.getReader) throw new ZipMemoryLimitError();
  const reader = response.body.getReader();
  const cancel = () => reader.cancel().catch(() => {});
  signal.addEventListener('abort', cancel, { once: true });
  let file;
  try {
    if (signal.aborted) throw signal.reason;
    if (!handle && total > ZIP_MEMORY_LIMIT) throw new ZipMemoryLimitError();
    progress(0, total);
    if (handle) file = await handle.createWritable();
    const parts = [];
    let received = 0;
    let next = 0;
    while (!signal.aborted) {
      const { value, done } = await reader.read();
      if (done || signal.aborted) break;
      if (!value.byteLength) continue;
      received += value.byteLength;
      if (!file && received > ZIP_MEMORY_LIMIT) throw new ZipMemoryLimitError();
      if (total && received > total) throw new Error('Invalid ZIP length');
      if (file) await file.write(value);
      else parts.push(new Blob([value]));
      const now = Date.now();
      if (now >= next || received === total) {
        progress(received, total);
        next = now + 150;
      }
    }
    if (signal.aborted) throw signal.reason;
    if (!received || (total && received !== total)) throw new Error('Incomplete ZIP');
    if (!file) return new Blob(parts, { type: 'application/zip' });
    // 校验通过才提交目标文件；取消、中断、磁盘错误都丢弃未提交的内容。
    progress(received, total, true);
    await file.close();
    return null;
  } catch (error) {
    cancel();
    if (file) await file.abort().catch(() => {});
    throw error;
  } finally {
    signal.removeEventListener('abort', cancel);
    reader.releaseLock();
  }
}
