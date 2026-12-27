// A File is only exposed once the entire stream has been checked and closed.
const MEMORY_LIMIT = 64 * 1024 * 1024;
const active = new Set(['queued', 'downloading', 'saving']);
export const isActive = item => active.has(item.state);

export function safeName(name) {
  return String(name || '').split(/[/\\]/).pop().replace(/[<>:"|?*\x00-\x1f\u202a-\u202e\u2066-\u2069]/g, '_')
    .trim().replace(/^\.+|[. ]+$/g, '') || 'download';
}

function responseName(res) {
  const header = res.headers.get('content-disposition') || '';
  const encoded = /filename\*=UTF-8''([^;]+)/i.exec(header);
  if (encoded) {
    try { return decodeURIComponent(encoded[1]); } catch { /* use ASCII fallback */ }
  }
  return /filename="?([^";]+)/i.exec(header)?.[1];
}

// Clean up abandoned temporary files after an unclean WebView shutdown.
let swept = false;
async function sweep(dir) {
  if (swept) return;
  swept = true;
  for await (const [key, handle] of dir.entries()) {
    if (handle.kind !== 'file' || !/^file-[a-f0-9-]+$/.test(key)) continue;
    const file = await handle.getFile().catch(() => null);
    if (file && file.lastModified < Date.now() - 86400000) await dir.removeEntry(key).catch(() => {});
  }
}

async function openSink(id) {
  // OPFS keeps large transfers off the JS heap. Older WebViews use a bounded fallback.
  const root = await globalThis.navigator?.storage?.getDirectory?.().catch(() => null);
  if (!root || !globalThis.FileSystemFileHandle?.prototype.createWritable) return null;
  const dir = await root.getDirectoryHandle('looklook-downloads', { create: true });
  sweep(dir).catch(() => {});
  const handle = await dir.getFileHandle(id, { create: true });
  const remove = () => dir.removeEntry(id).catch(() => {});
  try {
    return { handle, remove, writer: await handle.createWritable() };
  } catch (e) {
    await remove();
    throw e;
  }
}

export class DownloadQueue {
  items = [];
  listeners = new Set();
  running = 0;
  memory = 0;
  subscribe = fn => { this.listeners.add(fn); return () => this.listeners.delete(fn); };
  snapshot = () => this.items;
  notify() {
    this.items = [...this.items];
    for (const fn of this.listeners) fn();
  }
  add({ url, filename, device, request, file }) {
    const item = {
      id: 'file-' + Array.from(crypto.getRandomValues(new Uint32Array(4)), n => n.toString(16)).join('-'), url, filename: safeName(filename), device, request,
      explicit: Boolean(filename), started_at: Date.now(), received: file?.size ?? 0,
      state: file ? 'ready' : 'queued', file, speed: 0,
    };
    this.items.unshift(item);
    this.notify();
    this.pump();
    return item;
  }
  remove(item) {
    item.controller?.abort();
    item.removeFile?.();
    this.memory -= item.memory || 0;
    item.memory = 0;
    this.items = this.items.filter(x => x !== item);
    this.notify();
  }
  cancel(item) {
    if (item.state === 'queued') item.state = 'cancelled';
    else item.controller?.abort();
    this.notify();
  }
  retry(item) {
    if (!['failed', 'cancelled'].includes(item.state)) return;
    Object.assign(item, { state: 'queued', started_at: Date.now(), received: 0, total: null, error: null });
    this.notify();
    this.pump();
  }
  pump() {
    while (this.running < 2) {
      const item = [...this.items].reverse().find(x => x.state === 'queued');
      if (!item) return;
      this.running++;
      this.receive(item).finally(() => {
        this.running--;
        this.pump();
      });
    }
  }
  async receive(item) {
    const controller = new AbortController();
    const { signal } = controller;
    item.controller = controller;
    item.state = 'downloading';
    this.notify();
    let sink, reader, timer;
    const resetTimeout = () => {
      clearTimeout(timer);
      timer = setTimeout(() => { item.timeout = true; controller.abort(); }, 120000);
    };
    item.timeout = false;
    resetTimeout();
    try {
      const res = await item.request(signal);
      if (res.status !== 200 || res.redirected) throw Error('response');
      if (signal.aborted) throw Error('aborted');
      if (!item.explicit) item.filename = safeName(responseName(res) || item.filename);
      const size = res.headers.get('content-length');
      item.total = !res.headers.has('content-encoding') && /^\d+$/.test(size) ? Number(size) : null;
      reader = res.body.getReader();
      signal.addEventListener('abort', () => { reader.cancel().catch(() => {}); }, { once: true });
      sink = await openSink(item.id);
      if (!sink && item.total > MEMORY_LIMIT - this.memory) throw Error('limit');
      const parts = [];
      let last = Date.now(), bytes = 0;
      this.notify();
      while (true) {
        if (signal.aborted) throw Error('aborted');
        const { done, value } = await reader.read();
        if (signal.aborted) throw Error('aborted');
        if (done) break;
        resetTimeout();
        if (sink) await sink.writer.write(value);
        else {
          if (this.memory + value.byteLength > MEMORY_LIMIT) throw Error('limit');
          this.memory += value.byteLength;
          item.memory = (item.memory || 0) + value.byteLength;
          parts.push(value);
        }
        item.received += value.byteLength;
        const now = Date.now();
        if (now - last >= 250) {
          item.speed = Math.round((item.received - bytes) * 1000 / (now - last));
          bytes = item.received;
          last = now;
          this.notify();
        }
      }
      if (item.total != null && item.total !== item.received) throw Error('incomplete');
      if (sink) {
        await sink.writer.close();
        parts.push(await sink.handle.getFile());
        item.removeFile = sink.remove;
      }
      if (signal.aborted) throw Error('aborted');
      item.file = new File(parts, item.filename, { type: res.headers.get('content-type') || 'application/octet-stream' });
      item.state = 'ready';
    } catch (e) {
      const cancelled = signal.aborted && !item.timeout;
      controller.abort();
      await reader?.cancel().catch(() => {});
      await sink?.writer.abort().catch(() => {});
      await sink?.remove();
      this.memory -= item.memory || 0;
      item.memory = 0;
      item.state = cancelled ? 'cancelled' : 'failed';
      item.error = item.timeout ? Error('timeout') : e;
    } finally {
      clearTimeout(timer);
      item.speed = 0;
      item.controller = null;
      this.notify();
    }
  }
}
