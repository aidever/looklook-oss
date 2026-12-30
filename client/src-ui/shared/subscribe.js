// 推送订阅管理（docs/TRANSPORT_DESIGN_2026-12-09.md §6）：
// - `subscribe(device, path, onData, { since, pollMs, onOpen, onError })` → 返回取消函数。
// - 本机页面且 `/api/mux` 可用时用 `muxEventSource`（带 `X-LL-Device` 请求头）；
//   退路模式或远程 `rtcMode` 用原生 `EventSource`（带 `__lldev` 参数）。
//   Next 本地 HTTP 退路改用快照轮询，给多窗口的对话流、文件请求和身份核对留出连接。
// - 收到 `snapshot` 事件调 `onData(data, ver)`；断线由 EventSource 自动重连，若期间收到过更新的 `ver` 则带着最新 `?since=` 重开。
// - 目标是旧客户端（回 404/405，或 EventSource 4xx 进入 CLOSED）：对这台退回轮询原接口（去掉 `/events`），
//   经 `api.js`（`prio: 'background'`、单飞、超时 8 s），且本页面不再对该设备尝试 SSE。
// - 同一 `(device, path)` 多处订阅共用一条流（引用计数），最后一个取消时关闭流。

import { applyDeviceHeaders, deviceApi, deviceUrlWith, isLocalDevice, localApi, rtcMode } from './api.js';
import { consoleHost } from './consoleHost.js';
import { muxAvailable, muxEventSource, onTransportMode } from './transport.js';

const DEFAULT_POLL_TIMEOUT_MS = 8000;
const DEFAULT_RECONNECT_MS = 3000;
/** 推送流被拒（非 404/405）时先轮询，过这么久再试推送 */
const DEFAULT_SSE_RETRY_MS = 30_000;
const DEFAULT_BG_PAUSE_MS = 30_000;

const DEFAULT_POLL_MS = [
  ['/status', 10_000],
  ['/metrics', 10_000],
  ['/instances', 5000],
  ['/history/folders', 30_000],
  ['/assistant/summary', 5000],
];

function deltaKeyFor(apiPath) {
  const base = apiPath.split('?')[0];
  if (base === '/instances/events') return 'id';
  if (base === '/history/folders/events') return 'workdir';
  return null;
}

function isBgPausable(apiPath) {
  const base = apiPath.split('?')[0];
  return base === '/history/folders/events' || base === '/metrics/events';
}

function withDeltaParam(url) {
  const q = url.indexOf('?');
  if (q === -1) return `${url}?delta=1`;
  const base = url.slice(0, q);
  const params = new URLSearchParams(url.slice(q + 1));
  params.set('delta', '1');
  return `${base}?${params.toString()}`;
}

/** 规范化成不带 `/api` 前缀的接口路径（以 `/` 开头）。 */
function normalizeApiPath(path) {
  let s = String(path ?? '/');
  if (!s.startsWith('/')) s = `/${s}`;
  if (s.startsWith('/api/')) s = s.slice(4);
  return s;
}

/** 去掉路径里的 `/events`（保留查询参数），作为旧客户端的轮询路径。 */
export function pollPathOf(path) {
  const apiPath = normalizeApiPath(path);
  const q = apiPath.indexOf('?');
  if (q === -1) return apiPath.replace(/\/events$/, '');
  const base = apiPath.slice(0, q).replace(/\/events$/, '');
  return `${base}${apiPath.slice(q)}`;
}

/** 给 URL 附加或更新 `since` 查询参数。 */
export function withSince(url, since) {
  if (!since) return url;
  const s = String(since);
  const q = url.indexOf('?');
  if (q === -1) return `${url}?since=${encodeURIComponent(s)}`;
  const base = url.slice(0, q);
  const params = new URLSearchParams(url.slice(q + 1));
  params.set('since', s);
  const qs = params.toString();
  return qs ? `${base}?${qs}` : base;
}

function mergeKeyedDelta(previous, patch, keyField) {
  if (!Array.isArray(previous?.items) || !Array.isArray(patch.items)) return null;
  const rows = new Map(previous.items.map(row => [row[keyField], row]));
  const changed = new Set();
  for (const row of patch.items) {
    const k = row?.[keyField];
    if (!k || changed.has(k) || (!patch.order && !rows.has(k))) return null;
    changed.add(k);
    rows.set(k, row);
  }
  let items;
  if (patch.order === undefined) {
    items = [...rows.values()];
  } else {
    if (!Array.isArray(patch.order)) return null;
    items = [];
    for (const k of patch.order) {
      if (!rows.has(k)) return null;
      items.push(rows.get(k));
      rows.delete(k);
      changed.delete(k);
    }
    if (changed.size) return null;
  }
  const merged = { ...previous, items };
  for (const [k, v] of Object.entries(patch)) {
    if (k !== 'base' && k !== 'ver' && k !== 'items' && k !== 'order') merged[k] = v;
  }
  return merged;
}

function defaultPollMsFor(pollPath) {
  const q = pollPath.indexOf('?');
  const base = q === -1 ? pollPath : pollPath.slice(0, q);
  for (const [prefix, ms] of DEFAULT_POLL_MS) {
    if (base === prefix) return ms;
  }
  return 10_000;
}

/** 原生 EventSource 拿不到状态码：被关时用一次普通请求问清楚（拿到应答头就中止）。 */
async function defaultProbeStatus(url) {
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), 8000);
  try {
    const r = await fetch(url, { signal: ctrl.signal, credentials: 'same-origin', headers: { Accept: 'text/event-stream' } });
    return r.status;
  } catch {
    return 0;
  } finally {
    clearTimeout(timer);
    ctrl.abort();
  }
}

function defaultIsHidden() {
  return typeof document !== 'undefined' && Boolean(document.hidden);
}

function defaultPollFetch(device, pollPath, opts) {
  const client = device ? deviceApi(device) : localApi;
  return client.get(pollPath, opts);
}

/**
 * 创建订阅管理器（测试可注入假 EventSource / 假 muxEventSource / 假轮询函数与计时参数）。
 */
export function createSubscriber({
  isRtcMode = () => rtcMode,
  isMuxAvailable = () => muxAvailable(),
  openMuxEventSource = (url, opts) => muxEventSource(url, opts),
  openNativeEventSource = (url, opts) => new EventSource(url, opts),
  onModeChange = (fn) => onTransportMode(fn),
  isLocal = (dev) => isLocalDevice(dev),
  headersFor = (dev) => applyDeviceHeaders({}, dev),
  urlWithDevice = (url, dev) => deviceUrlWith(url, dev),
  pollFetch = defaultPollFetch,
  preferHttpPolling = () => false,
  probeStatus = defaultProbeStatus,
  isHidden = defaultIsHidden,
  pollTimeoutMs = DEFAULT_POLL_TIMEOUT_MS,
  reconnectMs = DEFAULT_RECONNECT_MS,
  sseRetryMs = DEFAULT_SSE_RETRY_MS,
  bgPauseMs = DEFAULT_BG_PAUSE_MS,
  tabShare = false,
  locks = typeof navigator !== 'undefined' ? navigator.locks : null,
  BroadcastChannelCtor = typeof BroadcastChannel === 'function' ? BroadcastChannel : null,
} = {}) {
  // 已知不支持 SSE 的设备（回 404/405 或 EventSource 4xx 进 CLOSED）：本页面不再对其尝试 SSE
  const noSseDevices = new Set();
  // `${devKey}\0${apiPath}` → 共享流条目（引用计数）
  const streams = new Map();
  let destroyed = false;

  const canShare = Boolean(tabShare && locks?.request && BroadcastChannelCtor);
  const tabId = canShare ? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}` : '';
  let isLeader = !canShare;
  let releaseLock = null;
  const peerSubs = new Map();
  let bc = null;

  function bcPost(msg) {
    if (!bc) return;
    try {
      bc.postMessage({ ...msg, from: tabId });
    } catch {}
  }

  function becomeLeader() {
    if (destroyed || isLeader) return;
    isLeader = true;
    for (const entry of streams.values()) {
      if (entry.closed || entry.bgPaused) continue;
      if (entry.mode === 'poll') startPolling(entry);
      else openSse(entry);
    }
    bcPost({ t: 'leader' });
  }

  if (canShare) {
    bc = new BroadcastChannelCtor('looklook-sub-v1');
    bc.onmessage = (ev) => {
      const m = ev?.data;
      if (!m || m.from === tabId || destroyed) return;
      if (m.t === 'leader' && !isLeader) {
        for (const entry of streams.values()) {
          if (!entry.closed) {
            bcPost({ t: 'sub', key: entry.key, device: entry.targetDevice, path: entry.apiPath, since: entry.lastVer });
          }
        }
        return;
      }
      if (isLeader) {
        if (m.t === 'sub') {
          let peers = peerSubs.get(m.key);
          if (!peers) {
            peers = new Map();
            peerSubs.set(m.key, peers);
          }
          if (!peers.has(m.from)) {
            const unsub = subscribe(m.device, m.path, () => {}, { since: m.since || undefined });
            peers.set(m.from, unsub);
          }
          const entry = streams.get(m.key);
          if (entry?.hasData) {
            bcPost({ t: 'data', key: m.key, data: entry.lastData, ver: entry.lastVer });
          } else if (entry?.opened) {
            bcPost({ t: 'open', key: m.key });
          }
        } else if (m.t === 'unsub') {
          const peers = peerSubs.get(m.key);
          const unsub = peers?.get(m.from);
          if (unsub) {
            peers.delete(m.from);
            unsub();
            if (peers.size === 0) peerSubs.delete(m.key);
          }
        }
      } else {
        const entry = streams.get(m.key);
        if (!entry || entry.closed) return;
        if (m.t === 'data') {
          entry.lastVer = m.ver;
          entry.lastData = m.data;
          entry.hasData = true;
          entry.opened = true;
          for (const sub of [...entry.subs]) {
            if (entry.subs.has(sub)) sub.onData(m.data, m.ver);
          }
        } else if (m.t === 'open') {
          entry.opened = true;
          for (const sub of [...entry.subs]) {
            if (entry.subs.has(sub)) sub.onOpen?.();
          }
        }
      }
    };
    const lockName = `looklook-sub-leader:${typeof location !== 'undefined' ? location.origin : 'local'}`;
    locks.request(lockName, { ifAvailable: true }, (lock) => {
      if (lock) {
        becomeLeader();
        return new Promise((resolve) => {
          releaseLock = resolve;
          if (destroyed) resolve();
        });
      }
      locks.request(lockName, () => {
        if (destroyed) return;
        becomeLeader();
        return new Promise((resolve) => {
          releaseLock = resolve;
          if (destroyed) resolve();
        });
      }).catch(() => becomeLeader());
    }).catch(() => becomeLeader());
  }

  let bgTimer = null;
  const onDocVisibility = () => {
    if (destroyed) return;
    if (isHidden()) {
      if (bgTimer !== null) return;
      bgTimer = setTimeout(() => {
        bgTimer = null;
        if (destroyed || !isHidden()) return;
        for (const entry of streams.values()) {
          if (entry.closed || !isBgPausable(entry.apiPath)) continue;
          entry.bgPaused = true;
          clearReopenTimer(entry);
          closeEs(entry);
        }
      }, bgPauseMs);
    } else {
      if (bgTimer !== null) {
        clearTimeout(bgTimer);
        bgTimer = null;
      }
      for (const entry of streams.values()) {
        if (entry.closed || !entry.bgPaused) continue;
        entry.bgPaused = false;
        if (isLeader && entry.mode === 'sse') openSse(entry);
      }
    }
  };
  if (typeof document !== 'undefined') {
    document.addEventListener('visibilitychange', onDocVisibility);
  }

  function resolveDevice(device) {
    if (!device || device === 'self' || isLocal(device)) {
      return { devKey: '__local__', targetDevice: null };
    }
    const id = String(device);
    return { devKey: id, targetDevice: id };
  }

  function closeEs(entry) {
    if (entry.es) {
      const old = entry.es;
      entry.es = null;
      try {
        old.close();
      } catch {
        /* 忽略已关闭的流 */
      }
    }
    entry.opened = false;
  }

  function clearReopenTimer(entry) {
    if (entry.reopenTimer !== null) {
      clearTimeout(entry.reopenTimer);
      entry.reopenTimer = null;
    }
  }

  function stopPolling(entry) {
    if (entry.pollTimer !== null) {
      clearInterval(entry.pollTimer);
      entry.pollTimer = null;
    }
    if (entry.onVisible && typeof document !== 'undefined') {
      document.removeEventListener('visibilitychange', entry.onVisible);
      entry.onVisible = null;
    }
    if (entry.pollAbortTimer !== null) {
      clearTimeout(entry.pollAbortTimer);
      entry.pollAbortTimer = null;
    }
    if (entry.pollCtrl) {
      const c = entry.pollCtrl;
      entry.pollCtrl = null;
      c.abort();
    }
  }

  function destroyEntry(entry) {
    if (entry.closed) return;
    entry.closed = true;
    clearReopenTimer(entry);
    if (entry.sseRetryTimer !== null) clearTimeout(entry.sseRetryTimer);
    closeEs(entry);
    stopPolling(entry);
    streams.delete(entry.key);
  }

  function runPollOnce(entry, { force = false } = {}) {
    if (entry.closed || entry.mode !== 'poll') return;
    if (!force && isHidden()) return;
    // 单飞：上一次轮询还在路上时跳过本轮
    if (entry.pollCtrl) return;
    const ctrl = new AbortController();
    entry.pollCtrl = ctrl;
    entry.pollAbortTimer = setTimeout(() => ctrl.abort(), pollTimeoutMs);
    let req;
    try {
      req = Promise.resolve(
        pollFetch(entry.targetDevice, entry.pollPath, {
          prio: 'background',
          deadline: pollTimeoutMs,
          signal: ctrl.signal,
        }),
      );
    } catch (err) {
      req = Promise.reject(err);
    }
    function finishPoll() {
      // 快速断线 → 恢复 → 断线时，上一轮的延迟回包不能清掉新请求或覆盖新快照。
      if (entry.pollCtrl !== ctrl) return false;
      clearTimeout(entry.pollAbortTimer);
      entry.pollAbortTimer = null;
      entry.pollCtrl = null;
      return !ctrl.signal.aborted && !entry.closed && entry.mode === 'poll';
    }
    req.then(
        (data) => {
          if (!finishPoll()) return;
          entry.hasData = true;
          entry.lastVer = null;
          entry.lastData = data;
          for (const sub of [...entry.subs]) {
            if (entry.subs.has(sub)) sub.onData(data, null);
          }
        },
        (err) => {
          if (!finishPoll()) return;
          if (err?.name === 'AbortError' || err?.code === 'DEVICE_CONNECTING') return;
          for (const sub of [...entry.subs]) {
            if (entry.subs.has(sub)) sub.onError?.(err);
          }
        },
      );
  }

  function startPolling(entry) {
    if (entry.closed || entry.mode === 'poll') return;
    clearReopenTimer(entry);
    closeEs(entry);
    entry.mode = 'poll';
    runPollOnce(entry, { force: true });
    entry.pollTimer = setInterval(() => runPollOnce(entry), entry.pollMs);
    if (typeof document !== 'undefined' && !entry.onVisible) {
      entry.onVisible = () => {
        if (!isHidden()) runPollOnce(entry);
      };
      document.addEventListener('visibilitychange', entry.onVisible);
    }
  }

  /** 推送暂时用不了（401/5xx、电脑正在重连）：先轮询，过一会儿再试推送，不永久放弃。 */
  function pollThenRetrySse(entry) {
    startPolling(entry);
    if (entry.sseRetryTimer !== null) return;
    entry.sseRetryTimer = setTimeout(() => {
      entry.sseRetryTimer = null;
      if (entry.closed || noSseDevices.has(entry.devKey)) return;
      stopPolling(entry);
      entry.mode = 'sse';
      openSse(entry);
    }, sseRetryMs);
  }

  function scheduleReopen(entry) {
    if (entry.closed || entry.mode !== 'sse' || entry.reopenTimer !== null) return;
    entry.reopenTimer = setTimeout(() => {
      entry.reopenTimer = null;
      if (!entry.closed && entry.mode === 'sse') openSse(entry);
    }, reconnectMs);
  }

  function openSse(entry) {
    if (entry.closed || entry.bgPaused) return;
    if (!isLeader) {
      bcPost({ t: 'sub', key: entry.key, device: entry.targetDevice, path: entry.apiPath, since: entry.lastVer });
      return;
    }
    clearReopenTimer(entry);
    closeEs(entry);
    if (noSseDevices.has(entry.devKey)) {
      startPolling(entry);
      return;
    }

    const since = entry.lastVer || '';
    const baseUrl = withSince(entry.ssePath, since);
    const rtc = isRtcMode();
    const useMux = !rtc && isMuxAvailable();
    entry.httpPolling = !rtc && !useMux && preferHttpPolling();
    if (entry.httpPolling) {
      startPolling(entry);
      return;
    }
    let es;
    try {
      if (useMux) {
        const headers = headersFor(entry.targetDevice) || {};
        es = openMuxEventSource(baseUrl, { headers });
      } else {
        const url = urlWithDevice(baseUrl, entry.targetDevice);
        es = openNativeEventSource(url, { withCredentials: true });
      }
    } catch {
      startPolling(entry);
      return;
    }

    entry.es = es;
    entry.mode = 'sse';
    entry.opened = false;
    entry.openedSince = since;

    const onOpen = () => {
      if (entry.es !== es || entry.closed) return;
      entry.opened = true;
      if (canShare && isLeader) bcPost({ t: 'open', key: entry.key });
      for (const sub of [...entry.subs]) {
        if (entry.subs.has(sub)) sub.onOpen?.();
      }
    };

    const deltaKey = deltaKeyFor(entry.apiPath);
    const onSnapshot = (ev) => {
      if (entry.es !== es || entry.closed) return;
      let data, ver;
      try {
        const parsed = JSON.parse(ev.data);
        ver = typeof parsed.ver === 'string' && parsed.ver ? parsed.ver : ev.lastEventId || null;
        if (ev.type === 'delta') {
          if (!deltaKey || !ver || !entry.lastVer || parsed.base !== entry.lastVer) throw new Error('version gap');
          data = mergeKeyedDelta(entry.lastData, parsed, deltaKey);
          if (!data) throw new Error('invalid delta');
        } else {
          if (!('data' in parsed)) throw new Error('invalid snapshot');
          data = parsed.data;
        }
      } catch {
        if (deltaKey) {
          closeEs(entry);
          entry.lastVer = null;
          entry.hasData = false;
          scheduleReopen(entry);
        }
        return;
      }
      entry.lastVer = ver;
      entry.lastData = data;
      entry.hasData = true;
      if (canShare && isLeader) bcPost({ t: 'data', key: entry.key, data, ver });
      for (const sub of [...entry.subs]) {
        if (entry.subs.has(sub)) sub.onData(data, ver);
      }
    };

    const onError = (ev) => {
      if (entry.es !== es || entry.closed) return;
      const status = ev?.status;
      const closed = es.readyState === 2;
      // 404/405：目标是旧客户端，没有推送端点，本页面不再对该设备试 SSE
      if (status === 404 || status === 405) {
        noSseDevices.add(entry.devKey);
        startPolling(entry);
        return;
      }
      // 原生 EventSource 被关（非 200 都会关，拿不到状态码）：问一次到底是没有这个接口，还是暂时不行（502、正在重连）
      if (closed && status == null) {
        closeEs(entry);
        const url = urlWithDevice(entry.ssePath, entry.targetDevice);
        Promise.resolve(probeStatus(url)).then((st) => {
          if (entry.closed) return;
          if (st === 404 || st === 405) {
            noSseDevices.add(entry.devKey);
            startPolling(entry);
          } else pollThenRetrySse(entry);
        });
        return;
      }
      // 其余 4xx / 204（如 401/403）导致 CLOSED：EventSource 不会重连，通知订阅方并先轮询，过一会儿再试推送
      if (closed) {
        if (typeof status === 'number' && status >= 400) {
          const err = Object.assign(new Error(`SSE HTTP ${status}`), { status });
          for (const sub of [...entry.subs]) {
            if (entry.subs.has(sub)) sub.onError?.(err);
          }
        }
        pollThenRetrySse(entry);
        return;
      }
      // 瞬断（readyState === CONNECTING）：若期间收到过新 ver，则关旧流并在退避后带新 ?since= 重开；
      // 否则交给 EventSource / MuxEventSource 自己重连。
      if (entry.lastVer && entry.lastVer !== entry.openedSince) {
        closeEs(entry);
        scheduleReopen(entry);
      }
    };

    es.onopen = onOpen;
    es.onerror = onError;
    es.addEventListener('snapshot', onSnapshot);
    if (deltaKey) es.addEventListener('delta', onSnapshot);
  }

  const unwatchMode = onModeChange?.(() => {
    if (destroyed || isRtcMode()) return;
    for (const entry of [...streams.values()]) {
      if (entry.closed) continue;
      if (entry.httpPolling && isMuxAvailable()) {
        stopPolling(entry);
        entry.httpPolling = false;
        entry.mode = 'sse';
      }
      if (entry.mode === 'sse') openSse(entry);
    }
  });

  function subscribe(device, path, onData, { since, pollMs, onOpen, onError } = {}) {
    if (destroyed || typeof onData !== 'function') return () => {};
    const { devKey, targetDevice } = resolveDevice(device);
    const apiPath = normalizeApiPath(path);
    const key = `${devKey}\0${apiPath}`;
    const pollPath = pollPathOf(apiPath);
    const interval = typeof pollMs === 'number' && pollMs > 0 ? pollMs : defaultPollMsFor(pollPath);

    let entry = streams.get(key);
    const sub = { onData, onOpen, onError, since: since || null };

    if (!entry) {
      entry = {
        key,
        devKey,
        targetDevice,
        apiPath,
        ssePath: deltaKeyFor(apiPath) ? withDeltaParam(`/api${apiPath}`) : `/api${apiPath}`,
        pollPath,
        pollMs: interval,
        mode: 'sse',
        es: null,
        opened: false,
        openedSince: '',
        lastVer: since || null,
        hasData: false,
        lastData: undefined,
        reopenTimer: null,
        sseRetryTimer: null,
        bgPaused: false,
        httpPolling: false,
        pollTimer: null,
        pollAbortTimer: null,
        pollCtrl: null,
        closed: false,
        subs: new Set([sub]),
      };
      streams.set(key, entry);
      if (noSseDevices.has(devKey)) startPolling(entry);
      else openSse(entry);
    } else {
      entry.subs.add(sub);
      // 后来者若更短的轮询周期，取较小值
      if (interval < entry.pollMs) {
        entry.pollMs = interval;
        if (entry.mode === 'poll' && entry.pollTimer !== null) {
          clearInterval(entry.pollTimer);
          entry.pollTimer = setInterval(() => runPollOnce(entry), entry.pollMs);
        }
      }
      // 复用已有流：若已有快照且版本不同于后来者的 since，立即补发一次；若流已 open，通知 onOpen
      if (entry.hasData && (!sub.since || sub.since !== entry.lastVer)) {
        const snapData = entry.lastData;
        const snapVer = entry.lastVer;
        queueMicrotask(() => {
          if (!entry.closed && entry.subs.has(sub)) sub.onData(snapData, snapVer);
        });
      } else if (entry.opened) {
        queueMicrotask(() => {
          if (!entry.closed && entry.subs.has(sub)) sub.onOpen?.();
        });
      }
    }

    let active = true;
    return () => {
      if (!active) return;
      active = false;
      entry.subs.delete(sub);
      if (entry.subs.size === 0) {
        if (canShare && !isLeader) bcPost({ t: 'unsub', key: entry.key });
        destroyEntry(entry);
      }
    };
  }

  return {
    subscribe,
    hasSseFallback: (device) => noSseDevices.has(resolveDevice(device).devKey),
    clearFallback: (device) => {
      if (device === undefined) noSseDevices.clear();
      else noSseDevices.delete(resolveDevice(device).devKey);
    },
    activeCount: () => streams.size,
    destroy: () => {
      destroyed = true;
      unwatchMode?.();
      if (bgTimer !== null) {
        clearTimeout(bgTimer);
        bgTimer = null;
      }
      if (typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', onDocVisibility);
      }
      for (const peers of peerSubs.values()) {
        for (const unsub of peers.values()) unsub();
      }
      peerSubs.clear();
      try {
        bc?.close();
      } catch {}
      bc = null;
      releaseLock?.();
      releaseLock = null;
      for (const entry of [...streams.values()]) destroyEntry(entry);
      streams.clear();
      noSseDevices.clear();
    },
  };
}

const singleton = createSubscriber({
  preferHttpPolling: () => Boolean(consoleHost.base),
  tabShare: typeof window !== 'undefined',
});

export const subscribe = singleton.subscribe;
export const hasSseFallback = singleton.hasSseFallback;
