// 页面级 LL-Mux 传输层单例（docs/TRANSPORT_DESIGN_2026-12-09.md §3）。
// - 何时用：非 WebRTC 远程模式（!rtcMode）且环境支持 WebSocket。
// - 懒连接：首次发起 muxFetch / muxEventSource 时才建立 `/api/mux` WebSocket。
// - 断线指数退避重连（0.5 s → 8 s）；连续建连失败 3 次 → 进入退路模式（纯 HTTP），每 60 s 探测一次能否恢复 mux。
// - 暴露 muxFetch（返回标准 Response，流式 body 与流控联动）和 muxEventSource（EventSource 兼容子集）。

import { CHUNK, MuxSession, abortError, encodeCtl, encodeData, parseFrame, parsePrio, prioName } from './llmux.js';
import { consoleHost } from './consoleHost.js';

const DEFAULT_BACKOFF_BASE = 500;
const DEFAULT_BACKOFF_MAX = 8000;
const DEFAULT_GIVE_UP = 3;
const DEFAULT_PROBE_MS = 60_000;
const DEFAULT_SSE_RETRY_MS = 3000;

const STRIP_REQ_HEADERS = new Set(['cookie', 'origin', 'host']);
const NULL_BODY_STATUS = new Set([101, 204, 205, 304]);

function detectRtcMode() {
  try {
    return typeof window !== 'undefined' && window.top !== window && Boolean(window.top.__llrtc);
  } catch {
    return false;
  }
}

function defaultMuxUrl() {
  try {
    if (typeof location === 'undefined' || !location.host) return null;
    return `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/mux`;
  } catch {
    return null;
  }
}

function normalizePath(path) {
  const s = String(path ?? '/');
  if (s.startsWith('/')) return s;
  try {
    const u = new URL(s, typeof location !== 'undefined' ? location.href : 'http://localhost/');
    return u.pathname + u.search;
  } catch {
    return `/${s}`;
  }
}

function normalizeHeaders(headers) {
  const pairs = [];
  if (!headers) return pairs;
  if (typeof headers.forEach === 'function' && typeof headers.get === 'function') {
    headers.forEach((v, k) => {
      if (v != null && !STRIP_REQ_HEADERS.has(k.toLowerCase())) pairs.push([k, String(v)]);
    });
  } else if (Array.isArray(headers)) {
    for (const item of headers) {
      if (Array.isArray(item) && item.length >= 2 && item[1] != null) {
        const k = String(item[0]);
        if (!STRIP_REQ_HEADERS.has(k.toLowerCase())) pairs.push([k, String(item[1])]);
      }
    }
  } else if (typeof headers === 'object') {
    for (const [k, v] of Object.entries(headers)) {
      if (v != null && !STRIP_REQ_HEADERS.has(k.toLowerCase())) pairs.push([k, String(v)]);
    }
  }
  return pairs;
}

function hasHeader(pairs, name) {
  const lower = name.toLowerCase();
  return pairs.some(([k]) => k.toLowerCase() === lower);
}

function setHeader(pairs, name, value) {
  const lower = name.toLowerCase();
  for (let i = pairs.length - 1; i >= 0; i--) {
    if (pairs[i][0].toLowerCase() === lower) pairs.splice(i, 1);
  }
  pairs.push([name, String(value)]);
}

function buildResponseHeaders(raw) {
  const h = new Headers();
  if (!Array.isArray(raw)) return h;
  for (const pair of raw) {
    if (!Array.isArray(pair) || pair.length < 2) continue;
    try {
      h.append(String(pair[0]), String(pair[1]));
    } catch {
      // 跳过不合法的响应头，不让整个响应失败
    }
  }
  return h;
}

async function prepareBody(body, headerPairs) {
  if (body == null) return { bytes: null, stream: null };
  if (typeof body === 'string') {
    return { bytes: new TextEncoder().encode(body), stream: null };
  }
  if (body instanceof Uint8Array) {
    return { bytes: body, stream: null };
  }
  if (body instanceof ArrayBuffer) {
    return { bytes: new Uint8Array(body), stream: null };
  }
  if (ArrayBuffer.isView(body)) {
    return { bytes: new Uint8Array(body.buffer, body.byteOffset, body.byteLength), stream: null };
  }
  if (typeof FormData !== 'undefined' && body instanceof FormData) {
    const res = new Response(body);
    const ct = res.headers.get('content-type');
    if (ct) setHeader(headerPairs, 'Content-Type', ct);
    return { bytes: new Uint8Array(await res.arrayBuffer()), stream: null };
  }
  if (typeof Blob !== 'undefined' && body instanceof Blob) {
    if (body.type && !hasHeader(headerPairs, 'content-type')) {
      headerPairs.push(['Content-Type', body.type]);
    }
    if (typeof body.stream === 'function') {
      return { bytes: null, stream: body.stream() };
    }
    return { bytes: new Uint8Array(await body.arrayBuffer()), stream: null };
  }
  throw new TypeError('不支持的请求体类型');
}

async function sendBytesChunked(stream, bytes, signal) {
  for (let off = 0; off < bytes.byteLength; off += CHUNK) {
    const slice = bytes.subarray(off, Math.min(off + CHUNK, bytes.byteLength));
    await stream.send(encodeData(slice), { signal });
  }
}

async function sendBodyFrames(stream, prepared, signal) {
  if (prepared.bytes) {
    await sendBytesChunked(stream, prepared.bytes, signal);
  } else if (prepared.stream) {
    const reader = prepared.stream.getReader();
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (value && value.byteLength > 0) {
          const chunk = value instanceof Uint8Array ? value : new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
          await sendBytesChunked(stream, chunk, signal);
        }
      }
    } finally {
      try {
        reader.releaseLock();
      } catch {}
    }
  }
  await stream.send(encodeCtl({ t: 'end' }), { signal });
}

/**
 * 增量 text/event-stream 解析器（支持 event:、多行 data:、id:、retry:、注释与 CR/LF/CRLF）。
 */
export class SseParser {
  constructor(onEvent, onRetry) {
    this._onEvent = onEvent;
    this._onRetry = onRetry;
    this._decoder = new TextDecoder();
    this._buf = '';
    this._firstChunk = true;
    this._skipNextLf = false;
    this._eventType = '';
    this._data = [];
    this._hasData = false;
    this.lastEventId = '';
  }

  feed(chunk) {
    let text = typeof chunk === 'string' ? chunk : this._decoder.decode(chunk, { stream: true });
    if (this._firstChunk) {
      this._firstChunk = false;
      if (text.startsWith('\uFEFF')) text = text.slice(1);
    }
    if (this._skipNextLf) {
      this._skipNextLf = false;
      if (text.startsWith('\n')) text = text.slice(1);
    }
    if (!text) return;
    this._buf += text;

    let start = 0;
    for (let i = 0; i < this._buf.length; i++) {
      const ch = this._buf.charCodeAt(i);
      if (ch === 10 || ch === 13) {
        const line = this._buf.slice(start, i);
        if (ch === 13) {
          if (i + 1 < this._buf.length) {
            if (this._buf.charCodeAt(i + 1) === 10) i += 1;
          } else {
            this._skipNextLf = true;
          }
        }
        start = i + 1;
        this._processLine(line);
      }
    }
    if (start > 0) this._buf = this._buf.slice(start);
  }

  flush() {
    const tail = this._decoder.decode();
    if (tail) this.feed(tail);
  }

  _processLine(line) {
    if (line === '') {
      if (this._hasData) {
        const type = this._eventType || 'message';
        const data = this._data.join('\n');
        this._eventType = '';
        this._data = [];
        this._hasData = false;
        this._onEvent({ type, data, lastEventId: this.lastEventId });
      } else {
        this._eventType = '';
      }
      return;
    }
    if (line.startsWith(':')) return;
    const colon = line.indexOf(':');
    let field;
    let value;
    if (colon === -1) {
      field = line;
      value = '';
    } else {
      field = line.slice(0, colon);
      value = line.slice(colon + 1);
      if (value.startsWith(' ')) value = value.slice(1);
    }
    if (field === 'event') {
      this._eventType = value;
    } else if (field === 'data') {
      this._data.push(value);
      this._hasData = true;
    } else if (field === 'id') {
      if (!value.includes('\0')) this.lastEventId = value;
    } else if (field === 'retry') {
      if (/^\d+$/.test(value)) this._onRetry?.(Number(value));
    }
  }
}

/**
 * 经由 LL-Mux 的 EventSource 兼容子集。
 */
export class MuxEventSource {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSED = 2;

  constructor(transport, url, { retryMs = DEFAULT_SSE_RETRY_MS, headers = null } = {}) {
    this.CONNECTING = 0;
    this.OPEN = 1;
    this.CLOSED = 2;
    this.url = String(url);
    this.readyState = 0;
    this.onopen = null;
    this.onmessage = null;
    this.onerror = null;
    this._transport = transport;
    this._retryMs = retryMs;
    this._headers = normalizeHeaders(headers);
    this._lastEventId = '';
    this._listeners = new Map();
    this._ctrl = null;
    this._retryTimer = null;
    this._connect();
  }

  addEventListener(type, fn) {
    if (typeof fn !== 'function') return;
    let set = this._listeners.get(type);
    if (!set) {
      set = new Set();
      this._listeners.set(type, set);
    }
    set.add(fn);
  }

  removeEventListener(type, fn) {
    this._listeners.get(type)?.delete(fn);
  }

  close() {
    if (this.readyState === 2) return;
    this.readyState = 2;
    if (this._retryTimer !== null) {
      clearTimeout(this._retryTimer);
      this._retryTimer = null;
    }
    this._offRetry?.();
    this._ctrl?.abort();
    this._ctrl = null;
  }

  _emit(type, ev) {
    if (type === 'open') this.onopen?.(ev);
    else if (type === 'message') this.onmessage?.(ev);
    else if (type === 'error') this.onerror?.(ev);
    const set = this._listeners.get(type);
    if (set) {
      for (const fn of [...set]) fn(ev);
    }
  }

  _scheduleReconnect() {
    if (this.readyState === 2) return;
    this.readyState = 0;
    if (this._retryTimer !== null) clearTimeout(this._retryTimer);
    const retry = () => {
      clearTimeout(this._retryTimer);
      this._retryTimer = null;
      this._offRetry?.();
      if (this.readyState !== 2) this._connect();
    };
    this._offRetry = this._transport.retryOnOpen(retry);
    this._retryTimer = setTimeout(retry, this._retryMs);
  }

  async _connect() {
    if (this.readyState === 2) return;
    this.readyState = 0;
    const ctrl = new AbortController();
    this._ctrl = ctrl;
    const headers = this._headers.map(([k, v]) => [k, v]);
    if (!hasHeader(headers, 'Accept')) headers.push(['Accept', 'text/event-stream']);
    if (this._lastEventId) setHeader(headers, 'Last-Event-ID', this._lastEventId);

    let res;
    try {
      res = await this._transport.muxFetch(this.url, {
        method: 'GET',
        headers,
        prio: 'view',
        signal: ctrl.signal,
        _noRetry: true,
      });
    } catch {
      if (this.readyState === 2) return;
      this.readyState = 0;
      this._emit('error', { type: 'error', target: this });
      this._scheduleReconnect();
      return;
    }

    if (this.readyState === 2) {
      res.body?.cancel?.().catch(() => {});
      return;
    }

    // 4xx 或 204：进入 CLOSED 并触发 onerror，不再自动重连（与浏览器 EventSource 一致）
    if ((res.status >= 400 && res.status < 500) || res.status === 204) {
      res.body?.cancel?.().catch(() => {});
      this.readyState = 2;
      this._emit('error', { type: 'error', status: res.status, target: this });
      return;
    }

    if (!res.ok || !res.body) {
      res.body?.cancel?.().catch(() => {});
      this.readyState = 0;
      this._emit('error', { type: 'error', status: res.status, target: this });
      this._scheduleReconnect();
      return;
    }

    this.readyState = 1;
    this._emit('open', { type: 'open', target: this });
    if (this.readyState === 2) {
      res.body.cancel().catch(() => {});
      return;
    }

    const parser = new SseParser(
      (ev) => {
        if (this.readyState === 2) return;
        this._lastEventId = ev.lastEventId;
        this._emit(ev.type, { type: ev.type, data: ev.data, lastEventId: ev.lastEventId, target: this });
      },
      (ms) => {
        if (ms > 0) this._retryMs = ms;
      },
    );
    parser.lastEventId = this._lastEventId;

    const reader = res.body.getReader();
    try {
      while (this.readyState !== 2) {
        const { done, value } = await reader.read();
        if (done) break;
        if (value && value.byteLength > 0) parser.feed(value);
      }
      parser.flush();
    } catch {
      // 网络断开或流错误：在下方统一触发 onerror 并重连
    } finally {
      try {
        reader.releaseLock();
      } catch {}
    }

    if (this.readyState === 2) return;
    this.readyState = 0;
    this._emit('error', { type: 'error', target: this });
    this._scheduleReconnect();
  }
}

/**
 * 创建传输层实例（测试可注入 WebSocket、url、rtcMode、退避与探测间隔）。
 */
export function createTransport({
  url,
  WebSocket: WsCtor,
  rtcMode,
  backoffBaseMs = DEFAULT_BACKOFF_BASE,
  backoffMaxMs = DEFAULT_BACKOFF_MAX,
  giveUp = DEFAULT_GIVE_UP,
  probeMs = DEFAULT_PROBE_MS,
  openTimeoutMs = 8000,
  helloTimeoutMs = 2500,
  browser = globalThis.window,
  sseRetryMs = DEFAULT_SSE_RETRY_MS,
} = {}) {
  const getWsCtor = () => WsCtor ?? (typeof globalThis.WebSocket === 'function' ? globalThis.WebSocket : null);
  const getUrl = () => (url !== undefined ? url : defaultMuxUrl());
  const isRtc = () => (rtcMode !== undefined ? Boolean(rtcMode) : detectRtcMode());

  let mode = !isRtc() && typeof getWsCtor() === 'function' && Boolean(getUrl()) ? 'mux' : 'disabled';
  let session = null;
  let failures = 0;
  let reconnectTimer = null;
  let probeTimer = null;
  let destroyed = false;
  let connectWaiters = [];
  const modeListeners = new Set();
  const retryStreams = new Set();
  let checking = null;
  let heartbeat = null;
  let activity = 0;

  // 复用网关的 ctl/hello。每轮一个短通道，旧响应不会确认下一轮。
  function verify(s) {
    if (checking?.session === s) return checking.promise;
    if (s.state !== 'open' || browser?.document?.hidden || s.streamCount >= s.peerMax) return;
    const ctrl = new AbortController();
    const probe = { session: s, ctrl, canceled: false };
    checking = probe;
    probe.promise = (async () => {
      const lastRx = s.lastRx;
      const timer = setTimeout(() => ctrl.abort(), helloTimeoutMs);
      let ch;
      try {
        ch = s.open({ label: 'ctl', prio: 'interactive' });
        await ch.send(encodeCtl({ t: 'hello', proto: 1 }), { signal: ctrl.signal });
        const reply = await ch.read({ signal: ctrl.signal });
        if (reply && parseFrame(reply)?.data?.t === 'hello') return;
      } catch {
        // 超时也可能是大文件仍在占用链路，下面复核实际收包。
      } finally {
        clearTimeout(timer);
        ch?.cancel();
        if (checking === probe) checking = null;
      }
      if (!destroyed && !probe.canceled && session === s && !browser?.document?.hidden && s.lastRx === lastRx) s.close();
    })();
    return probe.promise;
  }

  function stopHeartbeat() {
    clearInterval(heartbeat);
    heartbeat = null;
    checking?.ctrl.abort();
    checking = null;
  }

  function startHeartbeat(s) {
    if (!browser) return;
    let tick = Date.now();
    heartbeat = setInterval(() => {
      const now = Date.now();
      const suspended = now - tick > 4000;
      tick = now;
      if (session !== s || browser.document?.hidden || checking) return;
      const idle = now - activity > 30_000 && !s.streamCount;
      if (suspended || now - s.lastRx >= (idle ? 20_000 : 5000)) verify(s);
    }, 1000);
    heartbeat.unref?.();
  }

  function setMode(next) {
    if (mode === next) return;
    mode = next;
    for (const fn of [...modeListeners]) fn(mode);
  }

  function resolveWaiters(s) {
    if (!connectWaiters.length) return;
    const list = connectWaiters;
    connectWaiters = [];
    for (const w of list) w.resolve(s);
  }

  function rejectWaiters(err) {
    if (!connectWaiters.length) return;
    const list = connectWaiters;
    connectWaiters = [];
    for (const w of list) w.reject(err);
  }

  function clearTimers() {
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    if (probeTimer !== null) {
      clearTimeout(probeTimer);
      probeTimer = null;
    }
  }

  function scheduleProbe() {
    if (destroyed || probeTimer !== null || mode !== 'fallback') return;
    probeTimer = setTimeout(() => {
      probeTimer = null;
      if (destroyed || mode !== 'fallback' || session) return;
      startConnect(true);
    }, probeMs);
    probeTimer.unref?.();
  }

  function scheduleReconnect() {
    if (destroyed || reconnectTimer !== null || mode !== 'mux') return;
    const delay = Math.min(backoffBaseMs * 2 ** Math.max(0, failures - 1), backoffMaxMs);
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      if (destroyed || mode !== 'mux' || session) return;
      startConnect(false);
    }, delay);
  }

  function startConnect(isProbe) {
    if (destroyed || session) return;
    const Ws = getWsCtor();
    const targetUrl = getUrl();
    if (!Ws || !targetUrl || isRtc()) {
      setMode('disabled');
      rejectWaiters(new TypeError('mux 不可用'));
      return;
    }
    let openTimer;
    let opened = false;
    let s;
    try {
      s = new MuxSession(targetUrl, {
        WebSocket: Ws,
        onOpen: () => {
          if (destroyed || session !== s) return;
          opened = true;
          clearTimeout(openTimer);
          failures = 0;
          clearTimers();
          if (mode !== 'mux') setMode('mux');
          startHeartbeat(s);
          resolveWaiters(s);
          for (const retry of [...retryStreams]) retry();
        },
        onClose: () => {
          clearTimeout(openTimer);
          if (session === s) {
            stopHeartbeat();
            session = null;
          }
          if (destroyed) {
            rejectWaiters(new TypeError('传输层已关闭'));
            return;
          }
          if (isProbe && !opened) {
            // 退路模式下的 60 s 探测失败：保持退路模式，等下一轮
            scheduleProbe();
            return;
          }
          if (!opened) {
            failures += 1;
            rejectWaiters(new TypeError('Failed to fetch'));
            if (failures >= giveUp) {
              clearTimers();
              setMode('fallback');
              scheduleProbe();
              return;
            }
          } else {
            // 已连通后断开：重置建连失败计数，从 0.5 s 开始指数退避重连
            failures = 0;
          }
          if (mode === 'mux') scheduleReconnect();
        },
      });
    } catch {
      failures += 1;
      rejectWaiters(new TypeError('Failed to fetch'));
      if (failures >= giveUp) {
        clearTimers();
        setMode('fallback');
        scheduleProbe();
      } else if (mode === 'mux') {
        scheduleReconnect();
      }
      return;
    }
    session = s;
    // 浏览器的 WebSocket 握手可能长时间没有 open/error/close。只截止握手，不打断已打开的流。
    openTimer = setTimeout(() => {
      if (session === s && !opened) s.close();
    }, openTimeoutMs);
  }

  // 已连接先探活，退避中直接唤醒，未使用过的页面仍懒连接。
  function wake() {
    if (destroyed) return;
    if (browser.document?.hidden) {
      if (checking) {
        checking.canceled = true;
        checking.ctrl.abort();
        checking = null;
      }
      return;
    }
    if (session) {
      if (session.state === 'open') verify(session);
      return;
    }
    if (browser.navigator?.onLine === false) return;
    if (reconnectTimer === null && probeTimer === null) return;
    clearTimers();
    startConnect(mode === 'fallback');
  }
  const onPageShow = (event) => { if (event.persisted) wake(); };
  if (mode === 'mux') {
    browser?.addEventListener('online', wake);
    browser?.addEventListener('pageshow', onPageShow);
    browser?.document?.addEventListener('visibilitychange', wake);
  }

  function ensureSession(signal) {
    if (destroyed) return Promise.reject(new TypeError('传输层已关闭'));
    if (signal?.aborted) return Promise.reject(abortError());
    if (mode !== 'mux') return Promise.reject(new TypeError('mux 不可用'));
    if (session && session.state === 'open') return Promise.resolve(session);

    // 懒连接：若既没在连、也没在退避计时器里，立刻开始建连
    if (!session && reconnectTimer === null) {
      startConnect(false);
    }
    if (session && session.state === 'open') return Promise.resolve(session);
    if (mode !== 'mux') return Promise.reject(new TypeError('mux 不可用'));

    return new Promise((resolve, reject) => {
      const waiter = {
        resolve: (s) => {
          signal?.removeEventListener('abort', onAbort);
          resolve(s);
        },
        reject: (err) => {
          signal?.removeEventListener('abort', onAbort);
          reject(err);
        },
      };
      const onAbort = () => {
        const idx = connectWaiters.indexOf(waiter);
        if (idx !== -1) connectWaiters.splice(idx, 1);
        reject(abortError());
      };
      signal?.addEventListener('abort', onAbort, { once: true });
      connectWaiters.push(waiter);
    });
  }

  async function doFetchOnce(path, { method, headerPairs, prepared, prioNum, deadline, signal, beforeSend }) {
    let s = await ensureSession(signal);
    if (signal?.aborted) throw abortError();

    if (method !== 'GET' && method !== 'HEAD' && (checking || Date.now() - s.lastRx > 5000)) {
      await verify(s);
      if (signal?.aborted) throw abortError();
      // 还没有打开业务通道、更没有发出写入，允许在确认失联后改用新连接。
      if (session !== s) s = await ensureSession(signal);
      if (signal?.aborted) throw abortError();
    }
    if (consoleHost.beforeStream && (hasHeader(headerPairs, 'X-LL-Device') || hasHeader(headerPairs, 'X-Looklook-Shared') || /[?&]__ll(?:dev|shared)=/.test(path))) {
      const rejected = await consoleHost.beforeStream(path, headerPairs);
      if (signal?.aborted) throw abortError();
      if (rejected) return rejected;
    }
    beforeSend?.();
    activity = Date.now();
    const stream = s.open({ label: 'r', prio: prioNum, deadline });
    const onAbort = () => stream.cancel('abort');
    signal?.addEventListener('abort', onAbort, { once: true });
    let cleaned = false;
    const cleanup = () => {
      if (cleaned) return;
      cleaned = true;
      signal?.removeEventListener('abort', onAbort);
    };

    try {
      const canGzip = typeof DecompressionStream === 'function';
      await stream.send(encodeCtl({ t: 'req', m: method, p: path, h: headerPairs, ...(canGzip ? { z: 'gzip' } : {}) }), { signal });

      // 并发发请求体与等响应头（服务端可能在收完请求体前先回 401/413，也可能等收完再回 200）
      const sendDone = sendBodyFrames(stream, prepared, signal).catch(() => {
        // 服务端提前结束或断线时由读端统一报错，避免 unhandledRejection
      });

      while (true) {
        const raw = await stream.read({ signal });
        if (raw === null) {
          cleanup();
          if (signal?.aborted) throw abortError();
          throw new TypeError('Failed to fetch');
        }
        const f = parseFrame(raw);
        if (!f) continue;
        if (f.type === 'ctl' && f.data.t === 'res') {
          const status = Number(f.data.s) || 200;
          const resHeaders = buildResponseHeaders(f.data.h);
          if (NULL_BODY_STATUS.has(status)) {
            // 204/205/304 不能带 body 给 new Response；等服务端 end/CLOSE 后收尾
            sendDone.finally(() => {
              cleanup();
              stream.close();
            });
            return new Response(null, { status, headers: resHeaders });
          }

          // ReadableStream：highWaterMark=0 确保只有上层真的 pull/read 时才从通道取帧并补发 CREDIT
          const readable = new ReadableStream(
            {
              async pull(controller) {
                while (true) {
                  let chunkRaw;
                  try {
                    chunkRaw = await stream.read({ signal });
                  } catch (err) {
                    cleanup();
                    controller.error(err);
                    return;
                  }
                  if (chunkRaw === null) {
                    cleanup();
                    if (signal?.aborted) {
                      controller.error(abortError());
                    } else if (stream.disconnected || stream.cancelled) {
                      controller.error(new TypeError('Failed to fetch'));
                    } else {
                      controller.close();
                    }
                    return;
                  }
                  const frame = parseFrame(chunkRaw);
                  if (!frame) continue;
                  if (frame.type === 'data') {
                    if (frame.data.byteLength > 0) {
                      controller.enqueue(frame.data);
                      return;
                    }
                  } else if (frame.type === 'ctl') {
                    if (frame.data.t === 'end') {
                      cleanup();
                      stream.close();
                      controller.close();
                      return;
                    }
                    if (frame.data.t === 'err') {
                      cleanup();
                      stream.close();
                      controller.error(new TypeError('响应体出错'));
                      return;
                    }
                  }
                }
              },
              cancel() {
                cleanup();
                stream.cancel('cancel');
              },
            },
            { highWaterMark: 0 },
          );
          const bodyStream = f.data.z === 'gzip' && typeof DecompressionStream === 'function'
            ? readable.pipeThrough(new DecompressionStream('gzip'))
            : readable;
          return new Response(bodyStream, { status, headers: resHeaders });
        }
        if (f.type === 'ctl' && (f.data.t === 'err' || f.data.t === 'end')) {
          cleanup();
          stream.close();
          throw new TypeError('Failed to fetch');
        }
      }
    } catch (err) {
      cleanup();
      if (signal?.aborted) {
        stream.cancel('abort');
        throw abortError();
      }
      if (!stream.closed && !stream.remoteClosed) stream.cancel('error');
      throw err;
    }
  }

  /**
   * 经由 LL-Mux 发起 HTTP 请求，返回标准 Response。
   * 网络断开时抛 TypeError；幂等 GET 在断线时自动重试一次。
   */
  async function muxFetch(path, options = {}) {
    const method = String(options.method || 'GET').toUpperCase();
    const normPath = normalizePath(path);
    const prioNum = parsePrio(options.prio ?? (method === 'GET' ? 'view' : 'interactive'));
    const deadline = typeof options.deadline === 'number' && Number.isFinite(options.deadline) && options.deadline > 0 ? Math.round(options.deadline) : undefined;
    const signal = options.signal;

    if (signal?.aborted) throw abortError();

    const headerPairs = normalizeHeaders(options.headers);
    if (!hasHeader(headerPairs, 'X-LL-Prio')) {
      headerPairs.push(['X-LL-Prio', prioName(prioNum)]);
    }
    if (deadline !== undefined && !hasHeader(headerPairs, 'X-LL-Deadline')) {
      headerPairs.push(['X-LL-Deadline', String(deadline)]);
    }

    const prepared = await prepareBody(options.body, headerPairs);
    const canRetry = method === 'GET' && !options._noRetry;

    for (let attempt = 0; attempt < (canRetry ? 2 : 1); attempt++) {
      try {
        return await doFetchOnce(normPath, { method, headerPairs, prepared, prioNum, deadline, signal, beforeSend: options.beforeSend });
      } catch (err) {
        if (err?.code === 'REQUEST_NOT_SENT') throw err;
        if (err?.name === 'AbortError' || signal?.aborted) throw abortError();
        if (!canRetry || attempt > 0 || mode !== 'mux') {
          throw err instanceof TypeError ? err : new TypeError(err?.message || 'Failed to fetch');
        }
      }
    }
    throw new TypeError('Failed to fetch');
  }

  function muxEventSource(targetUrl, options = {}) {
    return new MuxEventSource(api, targetUrl, {
      retryMs: options?.retryMs ?? sseRetryMs,
      headers: options?.headers,
    });
  }

  const api = {
    muxFetch,
    muxEventSource,
    retryOnOpen(fn) {
      retryStreams.add(fn);
      return () => retryStreams.delete(fn);
    },
    /** 当前是否处于 mux 模式（而非 disabled 或 fallback）。 */
    isAvailable: () => !destroyed && mode === 'mux',
    mode: () => mode,
    onModeChange: (fn) => {
      modeListeners.add(fn);
      return () => modeListeners.delete(fn);
    },
    destroy: () => {
      destroyed = true;
      browser?.removeEventListener('online', wake);
      browser?.removeEventListener('pageshow', onPageShow);
      browser?.document?.removeEventListener('visibilitychange', wake);
      clearTimers();
      rejectWaiters(new TypeError('传输层已关闭'));
      session?.close();
      session = null;
      modeListeners.clear();
      retryStreams.clear();
    },
  };
  return api;
}

const singleton = createTransport();

export const muxFetch = singleton.muxFetch;
export const muxEventSource = singleton.muxEventSource;
export const muxAvailable = singleton.isAvailable;
export const transportMode = singleton.mode;
export const onTransportMode = singleton.onModeChange;
