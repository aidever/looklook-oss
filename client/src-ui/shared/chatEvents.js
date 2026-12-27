// 对话事件怎么收（docs/TRANSPORT_DESIGN_2026-12-09.md §3）：
// - 本机/局域网/HTTPS 直连且 `/api/mux` 可用时（mode === 'mux'）：每个对话一条 muxEventSource，
//   复用到同一条 WebSocket 上，所有挂着的对话都可以开。
// - 远程打开（WebRTC 经 Service Worker、平台 HTTPS HTTP/2，mode === 'sse'）：每个对话一条原生 EventSource。
// - `/api/mux` 用不了进入退路模式（mode === 'fallback'）：原生 EventSource，但只给当前显示着的对话开，避免占满 HTTP/1.1 的 6 条连接。

import { rtcMode } from './api.js';
import { muxAvailable, muxEventSource, onTransportMode } from './transport.js';

/** 'mux'：走 `/api/mux` 的 muxEventSource；'sse'：远程原生 EventSource；'fallback'：退路原生 SSE（只给显示着的对话开） */
export function chatEventsMode() {
  if (rtcMode) return 'sse';
  return muxAvailable() ? 'mux' : 'fallback';
}

export function onChatEventsMode(fn) {
  return onTransportMode(() => fn(chatEventsMode()));
}

/** 按当前传输模式打开一条对话事件流（mux 模式用 muxEventSource，否则原生 EventSource）。 */
export function openChatEventSource(url) {
  if (chatEventsMode() === 'mux') {
    return muxEventSource(url);
  }
  return new EventSource(url, { withCredentials: true });
}

// 在帧合并前逐条还原，否则同一帧的后续追加会丢掉前一段。每条连接独立维护。
export function chatDecoder() {
  let status = null;
  let seq = 0;
  return (type, data) => {
    if (type === 'status_delta') {
      if (!status || data.seq !== seq + 1 || !data.set || !data.append || !Array.isArray(data.remove)) {
        throw new Error('invalid status delta');
      }
      const next = { ...status, ...data.set };
      for (const key of data.remove) delete next[key];
      for (const [key, tail] of Object.entries(data.append)) {
        if (!['preview', 'cmd_output'].includes(key) || typeof next[key] !== 'string' || typeof tail !== 'string') {
          throw new Error('invalid status append');
        }
        next[key] += tail;
      }
      seq++;
      status = next;
      return ['status', next];
    }
    if (type !== 'items') {
      status = type === 'snapshot' ? data.status : type === 'status' ? data : null;
      seq = 0;
    }
    return [type, data];
  };
}

/** 旧服务端的 reset 和断线补读是独立 GET，返回顺序不保证与事件流一致。 */
export function chatSnapshotRecovery(load, dispatch, setError) {
  let pending = null;
  const cancel = () => { pending = null; };
  const receive = (type, data) => {
    if (type !== 'reset') {
      // 只要流里有新的正文，就不能再拿之前的补读覆盖它。状态变化本身不能替代正文。
      if (type === 'snapshot' || (type === 'items' && data?.items?.length)) cancel();
      else if (type === 'status' && pending) pending.status = data;
      dispatch({ type, data });
      return;
    }
    dispatch({ type: 'reset' });
    const request = {};
    pending = request;
    return load().then(
      (snapshot) => {
        if (pending !== request) return;
        cancel();
        setError(null);
        dispatch({ type: 'snapshot', data: snapshot });
        // 同会话的最新状态可能在补读期间先到了；切到新会话时以新快照为准。
        if (request.status && request.status.session_id === snapshot?.status?.session_id) {
          dispatch({ type: 'status', data: request.status });
        }
      },
      (error) => {
        if (pending !== request) return;
        cancel();
        setError(error);
      },
    );
  };
  return { receive, cancel };
}

/**
 * 帧级事件合并器（对标 opencode-rune 的 barrier-aware coalescing）：
 * - `snapshot` / `reset` 为结构屏障，先按序刷出挂起事件再同步派发；
 * - 同帧内的多次 `status` 更新只保留最新一条；但发生 `phase` 切换（如 running → idle / approval）时立即刷出；
 * - 同帧内连续的 `items` 片段（`next.start === prev.start + prev.items.length`）合并为一次派发，减少 React 重复渲染。
 */
export function createEventBatcher(deliver, schedule = null) {
  const sched = schedule ?? ((fn) => {
    if (typeof requestAnimationFrame === 'function') {
      const id = requestAnimationFrame(fn);
      return () => cancelAnimationFrame(id);
    }
    const id = setTimeout(fn, 16);
    return () => clearTimeout(id);
  });
  let queue = [];
  let cancelFrame = null;
  let lastPhase = null;

  const flush = () => {
    if (cancelFrame) {
      cancelFrame();
      cancelFrame = null;
    }
    if (!queue.length) return;
    const batch = queue;
    queue = [];
    for (const ev of batch) deliver(ev.type, ev.data);
  };

  const push = (type, data) => {
    if (type === 'snapshot' || type === 'reset') {
      if (type === 'snapshot') lastPhase = data?.status?.phase ?? null;
      flush();
      deliver(type, data);
      return;
    }
    if (type === 'status') {
      const phase = data?.phase ?? null;
      const phaseChanged = lastPhase !== null && phase !== lastPhase;
      lastPhase = phase;
      // 合并同帧中前一条 status（保留在最新位置以维持与 items 的先后关系）
      const last = queue.at(-1);
      if (last?.type === 'status') last.data = data;
      else queue.push({ type, data });
      if (phaseChanged) {
        flush();
        return;
      }
    } else if (type === 'items') {
      const last = queue.at(-1);
      if (
        last?.type === 'items' &&
        typeof last.data?.start === 'number' &&
        typeof data?.start === 'number' &&
        Array.isArray(last.data?.items) &&
        Array.isArray(data?.items) &&
        data.start === last.data.start + last.data.items.length
      ) {
        last.data = { ...data, start: last.data.start, items: [...last.data.items, ...data.items] };
      } else {
        queue.push({ type, data });
      }
    } else {
      queue.push({ type, data });
    }
    if (!cancelFrame) {
      cancelFrame = sched(() => {
        cancelFrame = null;
        flush();
      });
    }
  };

  const cancel = () => {
    if (cancelFrame) {
      cancelFrame();
      cancelFrame = null;
    }
    queue = [];
  };

  return { push, flush, cancel };
}
