// 本机接口：同源、JSON；写请求带 X-Looklook-Client（避开平台保留的 X-LL-*）。错误统一抛出 ApiError（code + params）。

import { abortError, parsePrio, prioName } from './llmux.js';
import { withOperator } from './operator.js';
import { muxAvailable, muxFetch } from './transport.js';

export class ApiError extends Error {
  constructor(status, code, params = {}) {
    super(code);
    this.status = status;
    this.code = code;
    this.params = params;
  }
}

// ---------------- 多设备（远程入口，服务端 docs/05 §6、§9） ----------------
// 远程打开且账户有多台电脑在线时，接口请求带 X-LL-Device 指定发给哪台电脑：
// 指定了 device 的请求发给那台；/instances/{id}… 发给这个终端所在的电脑；其余发给顶栏选中的电脑。
// 本机直连不带这个头。远程写入始终指定目标，避免启动页沿用旧的会话归属。
const routing = { multi: false, selected: null, def: null, devices: [], owners: new Map(), liveOwners: new Map(), locating: new Map(), routes: new Map([[null, { def: null, multi: false }]]) };
const INSTANCE_PATH = /^\/instances\/(?!(?:archived|events|idle)(?:[/?]|$))([a-z0-9]+)(?:[/?]|$)/;

/** 由界面（设备列表加载后、切换设备时）设置。 */
export function configureDevices({ multi, selected, def = null, devices }) {
  const previous = routing.routes;
  routing.multi = Boolean(multi);
  routing.selected = multi ? selected ?? null : null;
  routing.def = def;
  routing.devices = devices ?? [];
  routing.routes = new Map();
  if (def && def !== 'self') {
    for (const [k, v] of routing.owners) if (v.device === 'self') routing.owners.set(k, { device: def });
    for (const [k, v] of routing.liveOwners) if (v.device === 'self') routing.liveOwners.set(k, { device: def });
  }
  for (const d of routing.devices) {
    if (d?.id) {
      // Reuse the route only while access is uninterrupted. Closing and
      // reopening a peer cannot revive a mutation queued before the closure.
      const via = (d.shared && d.via) || null;
      const key = JSON.stringify([routing.multi, isLocalDevice(d.id), via, !!d.shared, d.access_mode, d.online !== false, d.url, d.direct?.url]);
      const prior = previous.get(d.id);
      routing.routes.set(d.id, prior?.key === key ? prior : { key, via });
      if (Array.isArray(d.terminals)) {
        for (const id of d.terminals) if (id) routing.owners.set(id, ownerRecord(id, d.id));
      }
    }
  }
  // A null transport target still has a device identity and access lifetime.
  const prior = previous.get(null);
  const listed = routing.routes.get(def) ?? (!multi && routing.devices.length === 1
    ? routing.routes.get(routing.devices[0]?.id) : undefined);
  const unchanged = prior.def === def && prior.multi === routing.multi && prior.listed === listed;
  routing.routes.set(null, unchanged ? prior : { def, multi: routing.multi, listed, via: listed?.via });
}

// Changing ownership and then switching back must not revive a queued approval.
function ownerRecord(id, device) {
  const current = terminalOwner(id);
  return current?.device === device ? current : { device };
}

const MAX_OWNERS = 512;
function setOwner(id, dev) {
  const record = ownerRecord(id, dev);
  routing.owners.delete(id);
  routing.owners.set(id, record);
  while (routing.owners.size > MAX_OWNERS) {
    const oldest = routing.owners.keys().next().value;
    if (oldest === undefined) break;
    routing.owners.delete(oldest);
  }
}

/** 记下终端所在的电脑（终端页按电脑加载列表后调用）。 */
export function rememberTerminals(device, items) {
  const dev = device === 'self' || (!rtcMode && !device) ? routing.def ?? 'self' : device;
  if (!dev) return;
  for (const i of items ?? []) {
    const id = typeof i === 'string' ? i : i?.id;
    if (id) setOwner(id, dev);
  }
}

/** 当前选中的电脑（不分设备时为 null）。 */
export function selectedDevice() {
  return routing.multi ? routing.selected : null;
}

/** 本机 App 里的本机设备 id（远程 WebRTC 打开时为 null）。 */
export function ownDevice() {
  return !rtcMode ? routing.def : null;
}

/** 是否是本机（127.0.0.1 直连，不经客户端 outbound WebRTC 转发）。 */
export function isLocalDevice(device) {
  return !rtcMode && (!device || device === 'self' || (Boolean(routing.def) && device === routing.def));
}

/** 同步各在线电脑当前快照里的终端归属，不参与 MAX_OWNERS 淘汰，防止多台电脑互相把活动会话挤掉。 */
export function setLiveOwners(map) {
  const next = new Map();
  for (const [id, dev] of map ?? []) {
    if (!id || !dev) continue;
    const record = ownerRecord(id, dev === 'self' ? routing.def ?? 'self' : dev);
    next.set(id, record);
    if (routing.owners.has(id)) routing.owners.set(id, record);
  }
  routing.liveOwners = next;
}

function terminalOwner(id) {
  return routing.liveOwners.get(id) ?? routing.owners.get(id);
}

export function terminalDevice(id) {
  const dev = terminalOwner(id)?.device ?? null;
  return dev === 'self' ? routing.def : dev;
}

/** 跨电脑通信的转发跳数：远程打开且目标是某台电脑名下的共享电脑时 outer=宿主、shared=共享电脑。 */
export function deviceTransport(device) {
  if (!device || isLocalDevice(device)) return { outer: null, shared: null };
  if (rtcMode) {
    const via = routing.routes.get(device)?.via;
    if (via) return { outer: via, shared: device };
  }
  return { outer: device, shared: null };
}

// A viewer embeds scripts and opens sockets relative to its own URL. A
// device query on the initial document alone is lost on the second request.
// Check the entry's routing support separately from the selected gateway.
export function browserViewerRoot(device, caps) {
  if (isLocalDevice(device)) return '/api/browser';
  if (rtcMode) {
    if (!window.top.__llrtc?.viewerPaths || !caps?.viewer_rtc) {
      throw new Error('远程入口或目标电脑尚不支持实时画面。请在目标电脑上打开，或更新后重试。');
    }
  } else if (!routing.viewerPaths) {
    throw new Error('当前入口无法将画面固定到选中的电脑，请在目标电脑上打开。');
  }
  const { outer, shared } = deviceTransport(device || routing.def);
  if (!outer || outer === 'self' || !/^[A-Za-z0-9_-]{1,128}$/.test(outer) ||
      (shared && !/^x-[A-Za-z0-9_-]{1,126}$/.test(shared)) ||
      (!shared && rtcMode && outer.startsWith('x-'))) {
    throw new Error('无法确认画面所在的电脑，请重新选择电脑。');
  }
  return '/api/browser/peer/' + outer + (shared ? '/shared/' + shared : '');
}

// Both callers construct a verified, query-free /web/ directory. Selkies
// normally opens its socket in a worker, outside the RTC page's WebSocket
// adapter. Keep video decoding workers and local connections unchanged.
export function browserViewerSource(base) {
  return rtcMode ? base + '?socket_worker=false' : base;
}

export function applyDeviceHeaders(target, device) {
  const { outer, shared } = deviceTransport(device);
  if (!outer) return target;
  if (typeof target?.setRequestHeader === 'function') {
    target.setRequestHeader('X-LL-Device', outer);
    if (shared) target.setRequestHeader('X-Looklook-Shared', shared);
  } else if (target) {
    target['X-LL-Device'] = outer;
    if (shared) target['X-Looklook-Shared'] = shared;
  }
  return target;
}

/** 给 iframe / SSE / 下载链接等普通 URL 加上跨设备路由参数（不改动站外 URL）。 */
export function deviceUrlWith(href, device) {
  const { outer, shared } = deviceTransport(device);
  if (!outer && !shared) return href;
  try {
    const u = new URL(href, location.href);
    if (outer) u.searchParams.set('__lldev', outer);
    if (shared) u.searchParams.set('__llshared', shared);
    return u.pathname + u.search + u.hash;
  } catch {
    return href;
  }
}

// Bound route discovery independently of the eventual operation. A stale online
// flag must not hang opening a deep link, and a successful lookup cancels its peers.
const LOCATE_BUDGET_MS = 6500;
const LOCATE_LOCAL_MS = 2200;
const LOCATE_PROBE_MS = 3800;
function locate(id) {
  if (!routing.locating.has(id)) {
    const ctrl = new AbortController();
    const deadline = setTimeout(() => ctrl.abort(), LOCATE_BUDGET_MS);
    const probe = async (device, ms, prio = 'view') => {
      const r = await request('GET', '/instances', undefined, { device, prio, deadline: ms, signal: ctrl.signal });
      if (!ctrl.signal.aborted) rememberTerminals(device ?? routing.def ?? 'self', r?.items);
      // 已归档会话不在活动列表里；从旧链接打开时仍按同一超时预算查找归属设备。
      if (!ctrl.signal.aborted && !terminalDevice(id) && /^[a-z2-7]{8}$/.test(id)) {
        const item = await request('GET', '/instances/' + id, undefined, { device, prio, deadline: ms, signal: ctrl.signal });
        if (!ctrl.signal.aborted && item?.id === id) rememberTerminals(device ?? routing.def ?? 'self', [item]);
      }
      return terminalDevice(id);
    };
    const run = async () => {
      if (!rtcMode) {
        try {
          if (await probe(null, LOCATE_LOCAL_MS)) return terminalDevice(id);
        } catch {
          /* No local match; try the online devices within the same budget. */
        }
      }
      const online = routing.devices.filter((d) => d.online && (rtcMode || d.id !== routing.def));
      if (!online.length || ctrl.signal.aborted) return terminalDevice(id);
      return new Promise((resolve) => {
        let left = online.length;
        let done = false;
        const finish = () => {
          if (done) return;
          done = true;
          ctrl.signal.removeEventListener('abort', finish);
          resolve(terminalDevice(id));
        };
        ctrl.signal.addEventListener('abort', finish, { once: true });
        for (const d of online) {
          // Prefer the selected computer without letting a stale peer monopolize the only read slot.
          probe(d.id, LOCATE_PROBE_MS, d.id === routing.selected ? 'interactive' : 'view')
            .then((owner) => { if (owner) finish(); }, () => {})
            .finally(() => { if (--left === 0) finish(); });
        }
      });
    };
    routing.locating.set(
      id,
      run().finally(() => {
        clearTimeout(deadline);
        ctrl.abort();
        routing.locating.delete(id);
      }),
    );
  }
  return routing.locating.get(id);
}

/** 会话在哪台电脑（新标签页里直接打开 /view?id=… 时还不知道）：多台电脑时去问一圈；只有一台时为 null */
export async function locateTerminal(id) {
  if (!routing.multi || !id) return null;
  if (!terminalDevice(id)) await locate(id);
  return terminalDevice(id);
}

async function deviceFor(path, options) {
  if (!routing.multi) {
    // A pending operation can outlive the picker after switching to one
    // computer. An explicit target must not silently become a local write.
    const requested = options.device;
    if (requested && requested !== 'self' && requested !== routing.def) {
      throw new ApiError(409, 'DEVICE_OFFLINE');
    }
    return null;
  }
  if (options.device !== undefined) return isLocalDevice(options.device) ? null : options.device;
  const m = path.match(INSTANCE_PATH);
  if (m) {
    const known = terminalDevice(m[1]) ?? await locate(m[1]);
    const target = known ?? (rtcMode ? routing.selected : null);
    return isLocalDevice(target) ? null : target;
  }
  return isLocalDevice(routing.selected) ? null : routing.selected;
}

// 退路模式（/api/mux 用不了时的 HTTP/1.1 调度器，docs/TRANSPORT_DESIGN_2026-12-09.md §7.1）：
// - 本机请求不排队（始终给本机留出连接）；
// - 快道（该电脑 60 s 内成功过）：全局最多 3 条、每台最多 2 条；
// - 慢道（其他尚未证明连通的电脑）：全局最多 1 条；
// - 交互请求单独保留一条；点击不会等后台读取腾出位置。各队列按优先级处理，支持取消。
const FAST_MAX = 3;
const FAST_PER_DEV = 2;
const SLOW_MAX = 1;
const FAST_TTL_MS = 60_000;
// Keep at most five remote HTTP/1.1 requests in flight, leaving room for local traffic.
const INTERACTIVE_MAX = 1;
const INTERACTIVE_QUEUE_MS = 5500;
const FALLBACK_JSON_READ_MS = 15_000;

function makeAbortController(signal, deadline) {
  const ctrl = new AbortController();
  let timer = null;
  const onAbort = () => ctrl.abort(signal?.reason);
  if (signal) {
    if (signal.aborted) ctrl.abort(signal.reason);
    else signal.addEventListener('abort', onAbort, { once: true });
  }
  if (typeof deadline === 'number' && Number.isFinite(deadline) && deadline > 0 && !ctrl.signal.aborted) {
    timer = setTimeout(() => ctrl.abort(), Math.round(deadline));
  }
  const cleanup = () => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    signal?.removeEventListener('abort', onAbort);
  };
  return { ctrl, cleanup };
}

export function createPeerScheduler({ now = () => Date.now(), fastMax = FAST_MAX, fastPerDev = FAST_PER_DEV, slowMax = SLOW_MAX, fastTtlMs = FAST_TTL_MS, interactiveMax = INTERACTIVE_MAX, interactiveQueueMs = INTERACTIVE_QUEUE_MS } = {}) {
  let fastActive = 0;
  let slowActive = 0;
  let interactiveActive = 0;
  const perDevice = new Map();
  const lastSuccess = new Map();
  const queue = [];

  const isFast = (device) => {
    const t = lastSuccess.get(device);
    return t !== undefined && now() - t < fastTtlMs;
  };

  const pump = () => {
    if (!queue.length) return;
    for (let i = 0; i < queue.length; i++) {
      const item = queue[i];
      const fast = isFast(item.device);
      const inDev = perDevice.get(item.device) ?? 0;
      const lane = item.prio === 0 ? 'interactive' : fast ? 'fast' : 'slow';
      if (lane === 'interactive') {
        if (interactiveActive >= interactiveMax) continue;
        interactiveActive += 1;
      } else if (lane === 'fast') {
        if (fastActive >= fastMax || inDev >= fastPerDev) continue;
        fastActive += 1;
        perDevice.set(item.device, inDev + 1);
      } else {
        if (slowActive >= slowMax) continue;
        slowActive += 1;
        perDevice.set(item.device, inDev + 1);
      }
      queue.splice(i, 1);
      i -= 1;
      item.start(lane);
      if (fastActive >= fastMax && slowActive >= slowMax && interactiveActive >= interactiveMax) break;
    }
  };

  function run(device, optsOrSignal, fn) {
    const opts = optsOrSignal && typeof optsOrSignal === 'object' && 'aborted' in optsOrSignal ? { signal: optsOrSignal } : optsOrSignal || {};
    const { ctrl, cleanup } = makeAbortController(opts.signal, opts.deadline);
    if (ctrl.signal.aborted) {
      cleanup();
      return Promise.reject(abortError());
    }
    // 本机请求（device 为空）不排队，直接执行
    if (!device) {
      return Promise.resolve()
        .then(() => fn(ctrl.signal))
        .finally(cleanup);
    }

    const prio = parsePrio(opts.prio ?? 'view');
    return new Promise((resolve, reject) => {
      let queuedTimer;
      const item = {
        device,
        prio,
        start(lane) {
          clearTimeout(queuedTimer);
          ctrl.signal.removeEventListener('abort', onQueuedAbort);
          const release = (ok) => {
            cleanup();
            if (ok) lastSuccess.set(device, now());
            if (lane === 'interactive') {
              interactiveActive--;
            } else {
              if (lane === 'fast') fastActive--;
              else slowActive--;
              const cur = (perDevice.get(device) ?? 1) - 1;
              if (cur <= 0) perDevice.delete(device);
              else perDevice.set(device, cur);
            }
            pump();
          };
          let result;
          try {
            result = fn(ctrl.signal);
          } catch (err) {
            release(false);
            reject(err);
            return;
          }
          Promise.resolve(result).then(
            (res) => {
              // 5xx（如网关回 502/503/504 表示目标连不上）不算成功，不升入快道
              const ok = !(res && typeof res.status === 'number' && res.status >= 500);
              release(ok);
              resolve(res);
            },
            (err) => {
              release(false);
              reject(err);
            },
          );
        },
      };
      const rejectQueued = (error) => {
        clearTimeout(queuedTimer);
        const idx = queue.indexOf(item);
        if (idx !== -1) queue.splice(idx, 1);
        ctrl.signal.removeEventListener('abort', onQueuedAbort);
        cleanup();
        reject(error);
      };
      const onQueuedAbort = () => rejectQueued(abortError());
      ctrl.signal.addEventListener('abort', onQueuedAbort, { once: true });
      if (prio === 0 && interactiveQueueMs > 0) {
        // This request has not been sent. Do not send a stale mutation after the caller has given up.
        queuedTimer = setTimeout(() => rejectQueued(new ApiError(504, 'REQUEST_NOT_SENT')), interactiveQueueMs);
      }
      // 按优先级升序、同优先级按入队顺序插入
      let at = queue.length;
      while (at > 0 && queue[at - 1].prio > prio) at -= 1;
      queue.splice(at, 0, item);
      pump();
    });
  }

  return {
    run,
    isFast,
    markSuccess: (device) => lastSuccess.set(device, now()),
    stats: () => ({ fastActive, slowActive, interactiveActive, queued: queue.length }),
  };
}

const peerScheduler = createPeerScheduler();

// 直连本机大文件原生 HTTP 旁路并发上限：最多 2 条，始终为 <img/video/a download>/EventSource/JS 分包保留 ≥4 条 HTTP/1.1 连接。
const BULK_HTTP_MAX = 2;
let bulkHttpActive = 0;
const bulkHttpQueue = [];
function withBulkHttpSlot(signal, fn) {
  if (signal?.aborted) return Promise.reject(abortError());
  const run = () => {
    bulkHttpActive += 1;
    let p;
    try {
      p = Promise.resolve(fn());
    } catch (e) {
      p = Promise.reject(e);
    }
    return p.finally(() => {
      bulkHttpActive -= 1;
      const next = bulkHttpQueue.shift();
      if (next) next();
    });
  };
  if (bulkHttpActive < BULK_HTTP_MAX) return run();
  return new Promise((resolve, reject) => {
    const start = () => {
      signal?.removeEventListener('abort', onAbort);
      if (signal?.aborted) return reject(abortError());
      run().then(resolve, reject);
    };
    const onAbort = () => {
      const idx = bulkHttpQueue.indexOf(start);
      if (idx !== -1) bulkHttpQueue.splice(idx, 1);
      reject(abortError());
    };
    signal?.addEventListener('abort', onAbort, { once: true });
    bulkHttpQueue.push(start);
  });
}

function hasRemoteRouting(fullPath, headers) {
  if (/[?&](?:__lldev|__llshared)=/.test(fullPath)) return true;
  for (const k of Object.keys(headers)) {
    const lk = k.toLowerCase();
    if (lk === 'x-ll-device' || lk === 'x-looklook-shared') return true;
  }
  return false;
}

export function withPeerSlot(device, optsOrSignal, fn) {
  const bypass = rtcMode || !device || isLocalDevice(device);
  return peerScheduler.run(bypass ? null : device, optsOrSignal, fn);
}

/**
 * 统一的本机接口传输：本机页面且 `/api/mux` 可用时走 muxFetch；否则走 HTTP fetch + 退路调度器。
 */
export function apiFetch(fullPath, options = {}) {
  return sendRequest(fullPath, options, routing.routes);
}

function sendRequest(fullPath, { method = 'GET', headers = {}, body, device = null, prio, deadline, signal, cache, boundedJsonRead = false, beforeSend, bypassMux = false }, routes) {
  const m = String(method || 'GET').toUpperCase();
  const p = prio ?? (m === 'GET' ? 'view' : 'interactive');
  const d = deadline !== undefined ? deadline : parsePrio(p) === 2 ? 10000 : undefined;
  const write = m !== 'GET' && m !== 'HEAD';
  const routeId = !device || isLocalDevice(device) ? null : device;
  const endpoint = write && rtcMode && !device ? routes.get(null).def : device;
  const { outer } = deviceTransport(endpoint);
  const reqHeaders = { ...headers };
  applyDeviceHeaders(reqHeaders, endpoint);
  const verify = write ? () => {
    const route = routes.get(routeId);
    if (!route || route !== routing.routes.get(routeId) ||
        (route.via && routes.get(route.via) !== routing.routes.get(route.via))) {
      throw new ApiError(504, 'REQUEST_NOT_SENT');
    }
    beforeSend?.();
  } : beforeSend;
  const canBypassMux = bypassMux && !rtcMode && !routeId && !hasRemoteRouting(fullPath, reqHeaders);
  if (!rtcMode && muxAvailable() && !canBypassMux) {
    return muxFetch(fullPath, { method: m, headers: reqHeaders, body, prio: p, deadline: d, signal, beforeSend: verify });
  }
  // 远程打开（rtcMode）也带：启动页 boot.js 据此给 LL-Mux 通道排优先级、设应答头期限
  const fallbackLimit = boundedJsonRead && !rtcMode && outer && m === 'GET' && parsePrio(p) === 1 && d === undefined
    ? FALLBACK_JSON_READ_MS : undefined;
  const limit = d ?? fallbackLimit;
  if (!('X-LL-Prio' in reqHeaders)) reqHeaders['X-LL-Prio'] = prioName(p);
  if (limit !== undefined && !('X-LL-Deadline' in reqHeaders)) reqHeaders['X-LL-Deadline'] = String(Math.round(limit));
  const doFetch = (sig) => {
    verify?.();
    return fetch(fullPath, { signal: sig, method: m, headers: reqHeaders, credentials: 'same-origin', cache: cache ?? 'no-store', body });
  };
  return withPeerSlot(outer, { prio: p, deadline: limit, signal }, (sig) => (
    canBypassMux ? withBulkHttpSlot(sig, () => doFetch(sig)) : doFetch(sig)
  )).catch((e) => {
    if (limit !== undefined && e?.name === 'AbortError' && !signal?.aborted) throw new ApiError(504, 'DEADLINE_EXCEEDED');
    throw e;
  });
}

function mapSharedEntry(x, extra = {}) {
  return {
    id: x.id,
    name: x.name || '',
    os: x.os || '',
    online: x.online !== false,
    terminals: [],
    shared: true,
    access_mode: x.access_mode,
    url: x.url || '',
    remark: x.remark || '',
    has_code: Boolean(x.has_code),
    problem: x.problem || null,
    ...extra,
  };
}

// 仅在本次页面内缓存，避免启动时从磁盘恢复已经移除的共享电脑。
const SHARED_EVENT = 'll-shared-devices';
const sharedByHost = new Map();
const sharedAsked = new Map();
const sharedAsking = new Map();

/** 问一台电脑名下的共享电脑；连不上、旧版客户端（REMOTE_FORBIDDEN）返回 null，保留上次的结果 */
async function fetchHostShared(host) {
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), 8000);
  try {
    const res = await fetch('/api/rtc/shared', {
      headers: { Accept: 'application/json', 'X-LL-Device': host.id },
      credentials: 'same-origin',
      cache: 'no-store',
      signal: ctrl.signal,
    });
    if (res.status === 403) return [];
    if (!res.ok) return null;
    const data = await res.json().catch(() => null);
    if (!Array.isArray(data?.items)) return null;
    return data.items.filter((x) => x && typeof x.id === 'string');
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

function refreshShared(hosts) {
  const now = Date.now();
  const due = hosts.filter((h) => {
    if (sharedAsking.has(h.id)) return false;
    const last = sharedAsked.get(h.id);
    if (last === undefined) return true;
    return now - last >= ((sharedByHost.get(h.id)?.length ?? 0) > 0 ? 60_000 : 600_000);
  });
  for (const h of due) {
    const request = fetchHostShared(h);
    sharedAsking.set(h.id, request);
    request.then((got) => {
      if (sharedAsking.get(h.id) !== request) return;
      sharedAsking.delete(h.id);
      sharedAsked.set(h.id, Date.now());
      if (got === null) return;
      const before = JSON.stringify(sharedByHost.get(h.id) ?? []);
      if (got.length) sharedByHost.set(h.id, got);
      else sharedByHost.delete(h.id);
      if (JSON.stringify(got) === before) return;
      try {
        window.dispatchEvent(new Event(SHARED_EVENT));
      } catch {
        // 测试环境没有 window 事件
      }
    });
  }
}

/** 共享电脑加了、改了、删了：下次加载设备列表时马上重新问这几台电脑 */
export function sharedChangedOn(...hostIds) {
  for (const id of hostIds) {
    sharedAsked.delete(id);
    sharedAsking.delete(id);
    sharedByHost.delete(id);
  }
}

export const SHARED_DEVICES_EVENT = SHARED_EVENT;

/** 设备列表 `{items:[{id,name,os,online,terminals}], default, max}`：远程打开时由启动页所在的平台应答并向在线电脑拉取共享电脑，
 *  本机/局域网由这台电脑应答（default 是本机）；拿不到（旧服务端、网络）时为 null。 */
export async function fetchDevices() {
  try {
    const res = rtcMode
      ? await fetch('/_ll/devices', { headers: { Accept: 'application/json' }, credentials: 'same-origin' })
      : await apiFetch('/api/rtc/devices', { headers: { Accept: 'application/json' }, prio: 'view' });
    if (!res.ok) return null;
    const d = await res.json();
    if (!Array.isArray(d?.items)) return null;
    routing.viewerPaths = d.viewer_paths === true;
    const items = d.items
      .filter((x) => x && typeof x.id === 'string')
      .map((x) => {
        const terminals = Array.isArray(x.terminals) ? x.terminals.filter((t) => typeof t === 'string') : [];
        // direct：公网 HTTPS 直连地址（连不上时在提示里写出来）
        const direct = typeof x.direct?.url === 'string' ? { url: x.direct.url } : undefined;
        if (x.shared === true) {
          return mapSharedEntry(x, { terminals, ...(direct ? { direct } : {}), via: x.via || null, via_name: x.via_name || '' });
        }
        return { id: x.id, name: x.name || '', os: x.os || '', online: x.online !== false, access_mode: x.access_mode, terminals, ...(direct ? { direct } : {}) };
      });
    if (rtcMode) {
      const hosts = items.filter((x) => x.online && !x.shared);
      const seen = new Set(items.map((x) => x.id));
      for (const host of hosts) {
        for (const x of sharedByHost.get(host.id) ?? []) {
          if (seen.has(x.id)) continue;
          seen.add(x.id);
          items.push(mapSharedEntry(x, { via: host.id, via_name: host.name }));
        }
      }
      refreshShared(hosts);
      // 已通过访问码握手的浏览器直连共享电脑，无需 via 或二次转发头。
      for (const x of window.top.__llrtc?.sharedDevices?.() ?? []) {
        if (!seen.has(x.id)) items.push(mapSharedEntry(x));
      }
    }
    // local_only：本机 App 的“只看本机”（远程打开时没有这个字段）
    return { items, default: d.default ?? null, max: d.max ?? null, localOnly: typeof d.local_only === 'boolean' ? d.local_only : null,
      // 只看本机时同一局域网里在线的其他电脑（点“直接打开”才连）
      lan: Array.isArray(d.lan) ? d.lan.filter((x) => x && typeof x.id === 'string').map((x) => ({ id: x.id, name: x.name || '', os: x.os || '', online: true })) : [] };
  } catch {
    return null;
  }
}

async function request(method, path, body, options = {}) {
  const chatInput = method === 'POST' && /^\/instances\/[^/]+\/chat\/input$/.test(path);
  const write = method !== 'GET';
  const instance = write && path.match(INSTANCE_PATH)?.[1];
  const initialOwner = instance && terminalOwner(instance);
  const { routes, def, multi, selected } = routing;
  body = withOperator(method, path, body);
  const headers = { Accept: 'application/json' };
  if (method !== 'GET') headers['X-Looklook-Client'] = '1';
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const device = await deviceFor(path, options);
  const owner = initialOwner || (instance && terminalOwner(instance));
  const routeCurrent = () => {
    if (!instance) return options.device !== undefined || selected === routing.selected;
    const now = terminalDevice(instance);
    if (owner && owner !== terminalOwner(instance)) return false;
    if (now) return now === (device || def);
    // An implicit write in multi-device mode requires a successful lookup.
    return !multi || options.device !== undefined;
  };
  const beforeSend = write || options.canSend ? () => {
    if ((options.canSend && !options.canSend()) || (write && !routeCurrent())) {
      throw new ApiError(504, 'REQUEST_NOT_SENT');
    }
  } : undefined;
  let res;
  try {
    // no-store：浏览器（Chrome 的缓存锁）会让同一网址的并发 GET 排队等前一个返回。多台电脑时各台的
    // `/api/instances` 网址相同、只是路由头不同，一台卡住会让其他电脑的请求也一起等。
    res = await sendRequest(`/api${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      device,
      prio: options.prio,
      deadline: options.deadline,
      signal: options.signal,
      boundedJsonRead: true,
      beforeSend,
    }, routes);
  } catch (e) {
    if (e instanceof ApiError || e.name === 'AbortError') throw e;
    throw new ApiError(0, chatInput ? 'CHAT_RECEIPT_UNKNOWN' : 'CLIENT_UNREACHABLE');
  }
  if (res.status === 204 && !chatInput) return null;
  // 回执可能在响应头之后断掉。空的 200 老接口仍兼容，聊天输入必须有完整对象。
  let data;
  try {
    data = await res.json();
  } catch (e) {
    if (e?.name === 'AbortError') throw e;
    if (res.ok && (!(e instanceof SyntaxError) || res.headers?.get('content-type')?.includes('json'))) {
      throw new ApiError(0, chatInput ? 'CHAT_RECEIPT_UNKNOWN' : 'CLIENT_UNREACHABLE');
    }
    data = null;
  }
  if (chatInput && ((res.ok && (!data || typeof data !== 'object' || Array.isArray(data))) ||
      ([502, 503, 504].includes(res.status) && !data?.error?.code))) {
    throw new ApiError(res.status, 'CHAT_RECEIPT_UNKNOWN');
  }
  if (!res.ok) {
    const e = data?.error ?? {};
    if (res.status === 401 && e.code === 'UNAUTHENTICATED') reloadForSession();
    throw new ApiError(res.status, e.code ?? 'INTERNAL', e.params ?? {});
  }
  return data;
}

// 远程打开时，平台或中转的子站会话（含 1 天的会话凭证）到期会返回 UNAUTHENTICATED（本机接口不返回这个码）。
// 刷新页面即重新走一次授权跳转；30 秒内最多一次，避免授权失败时反复刷新。
function reloadForSession() {
  const key = 'looklook.session-reload';
  try {
    const last = Number(sessionStorage.getItem(key) || 0);
    if (Date.now() - last < 30_000) return;
    sessionStorage.setItem(key, String(Date.now()));
  } catch {
    return;
  }
  window.location.reload();
}

/**
 * 读文件内容（预览、下载）用：带上多设备的 X-LL-Device，返回原始 Response；出错时抛 ApiError。
 * 普通链接（<a href> / <img src>）带不了请求头，远程有多台电脑时只有 `/api/instances/{id}/…` 能按终端转发，
 * 其他路径要用这个取回再显示或保存。
 */
export async function fetchRaw(path, options = {}) {
  const device = await deviceFor(path, options);
  let res;
  try {
    // 仅显式声明 bypassMux: true 的大文件下载/预览在本机直连时走原生 HTTP（限 2 并发），
    // 缩略图/宠物/聊天小图仍走 /api/mux，避免打满 HTTP/1.1 6 条连接池。
    // cache：网址带版本、内容不会变的（宠物动画）可以用 'default'，走浏览器缓存
    res = await apiFetch(`/api${path}`, {
      method: 'GET',
      device,
      prio: options.prio ?? 'view',
      deadline: options.deadline,
      signal: options.signal,
      cache: options.cache ?? 'no-store',
      bypassMux: Boolean(options.bypassMux),
    });
  } catch (e) {
    if (e instanceof ApiError || e.name === 'AbortError') throw e;
    throw new ApiError(0, 'CLIENT_UNREACHABLE');
  }
  if (!res.ok) {
    const e = (await res.json().catch(() => null))?.error ?? {};
    throw new ApiError(res.status, e.code ?? 'INTERNAL', e.params ?? {});
  }
  return res;
}

/** 请求体是文件本身（导入宠物包）：返回 JSON，出错抛 ApiError */
export async function postFile(path, file, options = {}) {
  const headers = { Accept: 'application/json', 'X-Looklook-Client': '1', 'Content-Type': 'application/octet-stream' };
  const { routes, selected } = routing;
  const device = await deviceFor(path, options);
  let res;
  try {
    res = await sendRequest(`/api${path}`, {
      method: 'POST',
      headers,
      body: file,
      device,
      prio: options.prio ?? 'bulk',
      deadline: options.deadline,
      signal: options.signal,
      bypassMux: true,
      beforeSend() {
        if (options.device === undefined && selected !== routing.selected) throw new ApiError(504, 'REQUEST_NOT_SENT');
      },
    }, routes);
  } catch (e) {
    if (e instanceof ApiError || e.name === 'AbortError') throw e;
    throw new ApiError(0, 'CLIENT_UNREACHABLE');
  }
  const data = await res.json().catch(() => null);
  if (!res.ok) {
    const e = data?.error ?? {};
    throw new ApiError(res.status, e.code ?? (res.status === 413 ? 'TOO_LARGE' : 'INTERNAL'), e.params ?? {});
  }
  return data;
}

/** 普通链接能不能直接打开不属于终端的接口（远程且有多台电脑时不能，见 fetchRaw）。 */
export const plainLinksWork = () => !routing.multi;

/**
 * 远程管理台经 WebRTC 打开（服务端 docs/06）：顶层是平台的启动页，管理台在它的同源 iframe 里，
 * 请求经 Service Worker 转给启动页、再经 DataChannel 发给电脑。
 */
export const rtcMode = (() => {
  try {
    return window.top !== window && Boolean(window.top.__llrtc);
  } catch {
    return false;
  }
})();

/**
 * 在隐藏的 iframe 里打开下载地址：浏览器边收边存（响应带 Content-Disposition: attachment），不占页面内存。
 * WebRTC 模式下 iframe 的请求同样经 Service Worker 转发，`device` 用 `__lldev` 指定电脑（启动页会去掉这个参数）。
 */
const activeDownloadFrames = [];
const MAX_DOWNLOAD_FRAMES = 8;

export function saveViaFrame(href, device) {
  const f = Object.assign(document.createElement('iframe'), { src: deviceUrlWith(href, device), hidden: true });
  f.setAttribute('aria-hidden', 'true');
  document.body.appendChild(f);
  activeDownloadFrames.push(f);
  while (activeDownloadFrames.length > MAX_DOWNLOAD_FRAMES) {
    activeDownloadFrames.shift()?.remove();
  }
  // 下载开始后 iframe 只需保留足够完成传输的时间，避免 6 小时长期挂在 DOM 里
  setTimeout(() => {
    const idx = activeDownloadFrames.indexOf(f);
    if (idx >= 0) activeDownloadFrames.splice(idx, 1);
    f.remove();
  }, 30 * 60_000);
}

/**
 * WebRTC 模式下的下载链接（`<a download>`，含代码里 `a.click()` 的）：浏览器可能把它当成顶层导航直接交给平台，
 * 拿到的是启动页。改成在隐藏的 iframe 里打开（见 [`saveViaFrame`]）。以前是取回存成 blob 再保存，
 * 大文件要整个放在内存里，手机上常常存不下。
 */
export function installRtcDownloads() {
  if (!rtcMode) return;
  document.addEventListener(
    'click',
    (e) => {
      const a = e.target instanceof Element ? e.target.closest('a[download]') : null;
      if (!a || e.defaultPrevented || a.hasAttribute('data-managed-download')) return;
      const url = new URL(a.href, location.href);
      // blob: 链接（这里自己生成的、fetchRaw 取回后保存的）照常下载
      if (url.protocol === 'blob:' || url.origin !== location.origin) return;
      e.preventDefault();
      saveViaFrame(url.href);
    },
    true,
  );
}

function client(device) {
  const o = device === undefined ? {} : { device };
  return {
    device: device === undefined ? undefined : device,
    get: (p, options) => request('GET', p, undefined, { ...options, ...o }),
    post: (p, b, options) => request('POST', p, b ?? {}, { ...options, ...o }),
    put: (p, b, options) => request('PUT', p, b ?? {}, { ...options, ...o }),
    patch: (p, b, options) => request('PATCH', p, b ?? {}, { ...options, ...o }),
    del: (p, options) => request('DELETE', p, undefined, { ...options, ...o }),
  };
}

export const api = client();
/** 只发给本机、不按选中的电脑转发的接口（“只看本机”开关）。 */
export const localApi = client(null);

/** 发给指定电脑的接口（多设备时；device 为空时同 `api`）。 */
export function deviceApi(device) {
  return device ? client(device) : api;
}
