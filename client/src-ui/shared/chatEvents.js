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
