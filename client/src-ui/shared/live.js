// 宠物版本号、桌面宠物状态的推送（docs/TRANSPORT_DESIGN_2026-12-09.md §3）：整页共用。
// 统一使用长轮询（`/pets/version?since=`、`/desktop/pet?since=`），本机页面经 `/api/mux` 复用发送（prio: 'background'、deadline: 40000），
// 不占 HTTP/1.1 连接池；远程打开或退路模式经同一个 api 入口照常长轮询。

import { api, localApi, rtcMode } from './api.js';
import { consoleHost } from './consoleHost.js';
import { muxAvailable } from './transport.js';

const LIVE_DEADLINE_MS = 40_000;

const subs = { pets: new Set(), desk: new Set() };
const last = { pets: null, desk: null };
const polling = { pets: false, desk: false };
const controllers = { pets: null, desk: null };

function emit(t, v) {
  last[t] = v;
  for (const fn of subs[t]) fn(v);
}

function sleep(ms, signal) {
  return new Promise((resolve) => {
    if (signal?.aborted) {
      resolve();
      return;
    }
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      resolve();
    };
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

async function pollLoop(t) {
  if (polling[t]) return;
  polling[t] = true;
  const ctrl = new AbortController();
  controllers[t] = ctrl;
  try {
    while (subs[t].size && !ctrl.signal.aborted) {
      try {
        // Next 多窗口共用 HTTP/1.1 连接池。mux 不可用时省去 since，读完快照就释放连接。
        const short = consoleHost.base && !rtcMode && !muxAvailable();
        const opts = { prio: 'background', deadline: LIVE_DEADLINE_MS, signal: ctrl.signal };
        if (t === 'pets') {
          const cur = short ? null : last.pets;
          const r = await (rtcMode ? api : localApi).get(`/pets/version${cur == null ? '' : `?since=${cur}`}`, opts);
          if (typeof r?.ver === 'number') emit('pets', r.ver);
          await sleep(short ? 10_000 : 200, ctrl.signal);
        } else {
          const cur = short ? null : last.desk?.seq;
          const r = await localApi.get(`/desktop/pet${cur == null ? '' : `?since=${cur}`}`, opts);
          if (r) emit('desk', r);
          await sleep(short ? 10_000 : 50, ctrl.signal);
        }
      } catch (e) {
        if (ctrl.signal.aborted || e?.name === 'AbortError') break;
        // 连不上（客户端旧、断网）：过一会儿再试
        await sleep(t === 'pets' ? 10000 : 3000, ctrl.signal);
      }
    }
  } finally {
    if (controllers[t] === ctrl) controllers[t] = null;
    polling[t] = false;
    // 退订刚结束时又有新订阅者：立刻补起一轮
    if (subs[t].size) pollLoop(t);
  }
}

function subscribe(t, fn) {
  subs[t].add(fn);
  if (last[t] != null) fn(last[t]);
  pollLoop(t);
  return () => {
    subs[t].delete(fn);
    if (!subs[t].size) {
      controllers[t]?.abort();
      controllers[t] = null;
    }
  };
}

/** 宠物版本号（变了就该重新取设置、宠物、台词）：`fn(ver)`，订阅时有就先给一次。返回退订函数 */
export const onPetsVer = (fn) => subscribe('pets', fn);

/** 桌面宠物状态（同 GET /api/desktop/pet）：`fn(state)`，订阅时有就先给一次。返回退订函数 */
export const onDeskState = (fn) => subscribe('desk', fn);
