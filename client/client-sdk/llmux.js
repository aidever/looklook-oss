// LL-Mux v2 前端协议层（docs/TRANSPORT_DESIGN_2026-12-09.md §2、§3，与 looklook-client/src/rtc/llmux.rs 对齐）。
// 纯协议逻辑，不依赖 DOM；WebSocket 构造函数可注入，便于 node --test 单测。

export const OP_OPEN = 1;
export const OP_MSG = 2;
export const OP_CLOSE = 3;
export const OP_CREDIT = 4;
export const OP_CANCEL = 5;
export const OP_HELLO = 6;

export const FRAME_CTL = 0x00;
export const FRAME_BIN = 0x01;
export const FRAME_TEXT = 0x02;
export const FRAME_MORE = 0x80;

/** 单帧数据最大字节数（与 rtc/frame.rs CHUNK 一致）。 */
export const CHUNK = 64 * 1024;
/** 旧端默认窗口额度（256 KiB，收到对端 HELLO 前或对端为旧版时按此兜底）。 */
export const LEGACY_WIN = 262144;
/** 每条通道每个方向的默认窗口额度（8 MiB，经 HELLO 协商）。 */
export const WIN = 8 * 1024 * 1024;
/** 兼容旧步长常量（按旧窗口一半 = 128 KiB；协商为大窗口后动态按 win/8，上限 1 MiB 补发）。 */
export const CREDIT_STEP = 131072;
/** 单会话最多同时开着的通道数。 */
export const MAX_STREAMS = 512;
/** 写队列超过此阈值时视为拥塞，降到 CONN_LOW 以下再唤醒发送方。 */
export const CONN_HIGH = 16 * 1024 * 1024;
export const CONN_LOW = 4 * 1024 * 1024;
/** 收方硬上限：单流 32 MiB、整会话 64 MiB，防坏对端。 */
export const STREAM_HARD = 32 * 1024 * 1024;
export const SESSION_HARD = 64 * 1024 * 1024;
/** 每发 4 个非 bulk 数据帧，至少轮到 1 个 bulk 帧（1:4 加权）。 */
export const BULK_EVERY = 4;

export const PRIO = Object.freeze({
  interactive: 0,
  view: 1,
  background: 2,
  bulk: 3,
});

const PRIO_NAMES = ['interactive', 'view', 'background', 'bulk'];
const encoder = new TextEncoder();
const decoder = new TextDecoder();

export function parsePrio(p) {
  if (typeof p === 'number' && Number.isInteger(p) && p >= 0 && p <= 3) return p;
  if (typeof p === 'string') {
    const s = p.trim().toLowerCase();
    if (s === 'interactive' || s === '0') return 0;
    if (s === 'view' || s === '1') return 1;
    if (s === 'background' || s === '2') return 2;
    if (s === 'bulk' || s === '3') return 3;
  }
  return 1;
}

export function prioName(p) {
  return PRIO_NAMES[parsePrio(p)] ?? 'view';
}

export function abortError() {
  if (typeof DOMException === 'function') {
    return new DOMException('The operation was aborted.', 'AbortError');
  }
  const e = new Error('The operation was aborted.');
  e.name = 'AbortError';
  return e;
}

function toBytes(data) {
  if (!data) return new Uint8Array(0);
  if (data instanceof Uint8Array) return data;
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  if (ArrayBuffer.isView(data)) return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  if (typeof data === 'string') return encoder.encode(data);
  throw new TypeError('不支持的载荷类型');
}

/** 编码载体消息：[op: u8][id: u32 BE][payload] */
export function encodeCarrier(op, id, payload) {
  const body = toBytes(payload);
  const out = new Uint8Array(5 + body.byteLength);
  out[0] = op & 0xff;
  const view = new DataView(out.buffer, out.byteOffset, out.byteLength);
  view.setUint32(1, id >>> 0, false);
  if (body.byteLength) out.set(body, 5);
  return out;
}

/** 解码载体消息；长度不足 5 字节返回 null。 */
export function decodeCarrier(buf) {
  const bytes = toBytes(buf);
  if (bytes.byteLength < 5) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return {
    op: bytes[0],
    id: view.getUint32(1, false),
    payload: bytes.subarray(5),
  };
}

/** 编码通道内控制帧：[0x00][JSON UTF-8] */
export function encodeCtl(obj) {
  const json = encoder.encode(JSON.stringify(obj));
  const out = new Uint8Array(1 + json.byteLength);
  out[0] = FRAME_CTL;
  out.set(json, 1);
  return out;
}

/** 编码通道内数据帧：[0x01|0x02 (| 0x80)][bytes] */
export function encodeData(data, { text = false, more = false } = {}) {
  const bytes = toBytes(data);
  const out = new Uint8Array(1 + bytes.byteLength);
  out[0] = (text ? FRAME_TEXT : FRAME_BIN) | (more ? FRAME_MORE : 0);
  if (bytes.byteLength) out.set(bytes, 1);
  return out;
}

/** 解析通道内帧（与 rtc/frame.rs parse 对齐）。 */
export function parseFrame(buf) {
  const bytes = toBytes(buf);
  if (bytes.byteLength === 0) return null;
  const kind = bytes[0];
  const rest = bytes.subarray(1);
  if (kind === FRAME_CTL) {
    try {
      const data = JSON.parse(decoder.decode(rest));
      if (data && typeof data === 'object' && !Array.isArray(data)) {
        return { type: 'ctl', data };
      }
    } catch {
      return null;
    }
    return null;
  }
  const base = kind & ~FRAME_MORE;
  if (base === FRAME_BIN || base === FRAME_TEXT) {
    return {
      type: 'data',
      text: base === FRAME_TEXT,
      more: (kind & FRAME_MORE) !== 0,
      data: rest,
    };
  }
  return null;
}

function encodeCredit(n) {
  const out = new Uint8Array(4);
  new DataView(out.buffer).setUint32(0, Math.min(n >>> 0, 0xffffffff), false);
  return out;
}

/** 简易 FIFO 队列（用游标避免频繁 shift 拷贝）。 */
class Deque {
  constructor() {
    this._items = [];
    this._head = 0;
  }

  get length() {
    return this._items.length - this._head;
  }

  push(item) {
    this._items.push(item);
  }

  shift() {
    if (this._head >= this._items.length) return undefined;
    const item = this._items[this._head++];
    if (this._head > 64 && this._head * 2 >= this._items.length) {
      this._items = this._items.slice(this._head);
      this._head = 0;
    }
    return item;
  }

  /** 移除满足条件的项，返回被移除项的 bytes 之和。 */
  removeWhere(pred) {
    let removedBytes = 0;
    if (this._head >= this._items.length) return 0;
    const kept = [];
    for (let i = this._head; i < this._items.length; i++) {
      const item = this._items[i];
      if (pred(item)) {
        removedBytes += item.bytes ?? 0;
      } else {
        kept.push(item);
      }
    }
    this._items = kept;
    this._head = 0;
    return removedBytes;
  }

  clear() {
    this._items = [];
    this._head = 0;
  }
}

/**
 * 优先级写队列（与 llmux.rs Queues 对齐）：
 * 控制消息最先；数据按 0(interactive) → 1(view) → 2(background) 严格优先；
 * 3(bulk) 与其他档按 1:4 交替，既不抢占也不饿死。
 */
export class WriteQueue {
  constructor() {
    this.ctl = new Deque();
    this.data = [new Deque(), new Deque(), new Deque(), new Deque()];
    this.sinceBulk = 0;
  }

  get size() {
    return this.ctl.length + this.data[0].length + this.data[1].length + this.data[2].length + this.data[3].length;
  }

  pushCtl(frame) {
    this.ctl.push({ frame, bytes: 0, streamId: 0, ctl: true });
  }

  pushData(prio, frame, bytes, streamId = 0, op = OP_MSG) {
    this.data[parsePrio(prio)].push({ frame, bytes, streamId, op, ctl: false });
  }

  /** 取消某条通道时丢弃它还没发出的 OP_MSG 数据帧（保留其他流与控制帧）。 */
  dropStreamData(streamId) {
    let dropped = 0;
    for (let p = 0; p < 4; p++) {
      dropped += this.data[p].removeWhere((x) => x.streamId === streamId && x.op === OP_MSG);
    }
    return dropped;
  }

  pop() {
    if (this.ctl.length > 0) return this.ctl.shift();
    const bulkDue = this.sinceBulk >= BULK_EVERY && this.data[3].length > 0;
    if (!bulkDue) {
      for (let p = 0; p < 3; p++) {
        if (this.data[p].length > 0) {
          this.sinceBulk += 1;
          return this.data[p].shift();
        }
      }
    }
    if (this.data[3].length > 0) {
      this.sinceBulk = 0;
      return this.data[3].shift();
    }
    return null;
  }

  clear() {
    this.ctl.clear();
    for (let p = 0; p < 4; p++) this.data[p].clear();
    this.sinceBulk = 0;
  }
}

/** 一条多路复用通道。 */
export class MuxStream {
  constructor(session, id, prio, initWin) {
    this.session = session;
    this.id = id;
    this.prio = prio;
    this.sendAvail = initWin;
    this.queuedBytes = 0;
    this.consumed = 0;
    this.closed = false;
    this.remoteClosed = false;
    this.cancelled = false;
    this.disconnected = false;
    this.cancelReason = null;
    this._rxQueue = new Deque();
    this._readWaiters = [];
    this._sendWaiters = [];
  }

  get congested() {
    return this.sendAvail <= 0 || this.session.isCongested();
  }

  /**
   * 发送一帧（MSG 载荷）。对方额度不足或连接写队列拥塞时等待 CREDIT / 低水位；
   * 通道或连接关闭时抛 TypeError，signal 中止时抛 AbortError。
   */
  send(frameBytes, { signal } = {}) {
    const payload = toBytes(frameBytes);
    if (signal?.aborted) return Promise.reject(abortError());
    if (this.closed || this.remoteClosed || this.session.state === 'closed') {
      return Promise.reject(new TypeError('通道已关闭'));
    }
    if (!this.congested) {
      this._enqueueMsg(payload);
      return Promise.resolve();
    }
    if (this.session.isCongested()) {
      this.session._wasCongested = true;
      this.session._armDrain();
    }
    return new Promise((resolve, reject) => {
      const waiter = {
        resolve: () => {
          signal?.removeEventListener('abort', onAbort);
          if (this.closed || this.remoteClosed || this.session.state === 'closed') {
            reject(new TypeError('通道已关闭'));
            return;
          }
          if (this.congested) {
            // 仍拥塞（比如被并发写入或连接高水位挡住），继续排队等待
            this._sendWaiters.push(waiter);
            return;
          }
          this._enqueueMsg(payload);
          resolve();
        },
        reject: (err) => {
          signal?.removeEventListener('abort', onAbort);
          reject(err);
        },
      };
      const onAbort = () => {
        const idx = this._sendWaiters.indexOf(waiter);
        if (idx !== -1) this._sendWaiters.splice(idx, 1);
        reject(abortError());
      };
      signal?.addEventListener('abort', onAbort, { once: true });
      this._sendWaiters.push(waiter);
    });
  }

  _enqueueMsg(payload) {
    this.sendAvail -= payload.byteLength;
    this.session._pushData(this.prio, encodeCarrier(OP_MSG, this.id, payload), payload.byteLength, this.id, OP_MSG);
  }

  /**
   * 读取下一帧（MSG 载荷）。只有真正被上层读走时才计入消费并按需补发 CREDIT。
   * 通道正常结束返回 null；signal 中止抛 AbortError。
   */
  read({ signal } = {}) {
    if (signal?.aborted) return Promise.reject(abortError());
    if (this._rxQueue.length > 0) {
      const msg = this._rxQueue.shift();
      this._onConsumed(msg.byteLength);
      return Promise.resolve(msg);
    }
    if (this.closed || this.remoteClosed || this.session.state === 'closed') {
      return Promise.resolve(null);
    }
    return new Promise((resolve, reject) => {
      const waiter = {
        resolve: (msg) => {
          signal?.removeEventListener('abort', onAbort);
          resolve(msg);
        },
        reject: (err) => {
          signal?.removeEventListener('abort', onAbort);
          reject(err);
        },
      };
      const onAbort = () => {
        const idx = this._readWaiters.indexOf(waiter);
        if (idx !== -1) this._readWaiters.splice(idx, 1);
        reject(abortError());
      };
      signal?.addEventListener('abort', onAbort, { once: true });
      this._readWaiters.push(waiter);
    });
  }

  /** 正常关闭：在已排队的数据后面发 CLOSE。 */
  close() {
    if (this.closed) return;
    this.closed = true;
    const removed = this.session._removeStream(this.id);
    if (removed && !this.remoteClosed && this.session.state !== 'closed') {
      this.session._pushData(this.prio, encodeCarrier(OP_CLOSE, this.id), 0, this.id, OP_CLOSE);
    }
    this._wakeSendError(new TypeError('通道已关闭'));
    this._wakeReadEof();
  }

  /** 中止通道：最高优先级立即发 CANCEL，并丢弃未发出的该通道数据帧。 */
  cancel(reason = '') {
    if (this.closed) return;
    this.closed = true;
    this.cancelled = true;
    if (reason) this.cancelReason = reason;
    const removed = this.session._removeStream(this.id);
    this.session._dropStreamData(this.id);
    if (removed && !this.remoteClosed && this.session.state !== 'closed') {
      const payload = reason ? encoder.encode(reason) : new Uint8Array(0);
      this.session._pushCtl(encodeCarrier(OP_CANCEL, this.id, payload));
    }
    this._rxQueue.clear();
    this._wakeSendError(new TypeError('通道已中止'));
    this._wakeReadEof();
  }

  _onIncomingMsg(payload) {
    // 若有等待读取的上层，直接交付并立即计为已消费
    if (this._readWaiters.length > 0) {
      const w = this._readWaiters.shift();
      this._onConsumed(payload.byteLength, true);
      w.resolve(payload);
      return;
    }
    this.queuedBytes += payload.byteLength;
    this.session.queuedTotal += payload.byteLength;
    if (this.queuedBytes > STREAM_HARD || this.session.queuedTotal > SESSION_HARD) {
      this.cancel('overflow');
      return;
    }
    this._rxQueue.push(payload);
  }

  _onConsumed(n, direct = false) {
    if (!direct) {
      this.queuedBytes = Math.max(0, this.queuedBytes - n);
      this.session.queuedTotal = Math.max(0, this.session.queuedTotal - n);
    }
    this.consumed += n;
    const effectiveWin = Math.min(this.session.win, this.session.peerWin);
    const step = Math.min(
      1024 * 1024,
      Math.max(Math.min(Math.floor(effectiveWin / 2), LEGACY_WIN / 2), Math.floor(effectiveWin / 8)),
    );
    if (this.consumed >= step && !this.closed && !this.remoteClosed && this.session.state !== 'closed') {
      const give = this.consumed;
      this.consumed = 0;
      this.session._pushCtl(encodeCarrier(OP_CREDIT, this.id, encodeCredit(give)));
    }
  }

  _addCredit(n) {
    this.sendAvail += n;
    this._wakeSendReady();
  }

  _wakeSendReady() {
    if (this.congested || this._sendWaiters.length === 0) return;
    const waiters = this._sendWaiters.splice(0);
    for (const w of waiters) w.resolve();
  }

  _wakeSendError(err) {
    if (this._sendWaiters.length === 0) return;
    const waiters = this._sendWaiters.splice(0);
    for (const w of waiters) w.reject(err);
  }

  _wakeReadEof() {
    if (this._readWaiters.length === 0) return;
    const waiters = this._readWaiters.splice(0);
    for (const w of waiters) w.resolve(null);
  }

  _onRemoteClose(cancelled, reason) {
    this.remoteClosed = true;
    if (cancelled) {
      this.cancelled = true;
      this.cancelReason = reason || null;
      this._rxQueue.clear();
    }
    this._wakeSendError(new TypeError(cancelled ? '对端中止了通道' : '对端关闭了通道'));
    // CLOSE 允许上层先读完队列里已到的数据，再看到 EOF
    if (this._rxQueue.length === 0) {
      this._wakeReadEof();
    }
  }

  _onDisconnect() {
    this.remoteClosed = true;
    this.disconnected = true;
    this._rxQueue.clear();
    this._wakeSendError(new TypeError('连接已断开'));
    this._wakeReadEof();
  }
}

/**
 * LL-Mux v2 客户端会话（页面是发起方，通道 id 用奇数：1, 3, 5…）。
 * 连上后立刻发 HELLO，随后可直接开通道（`/api/mux` 服务端固定为 v2）。
 */
export class MuxSession {
  constructor(url, { WebSocket: WsCtor = globalThis.WebSocket, onOpen, onClose, win = WIN, maxStreams = MAX_STREAMS } = {}) {
    if (typeof WsCtor !== 'function') {
      throw new TypeError('WebSocket 不可用');
    }
    this.url = url;
    this.win = win;
    this.maxStreams = maxStreams;
    // 收到对端 HELLO 前按 LEGACY_WIN 兜底，避免向旧端超发或死锁
    this.peerWin = Math.min(win, LEGACY_WIN);
    this.peerMax = maxStreams;
    this.peerHello = null;
    this.helloReceived = false;
    this.lastRx = Date.now();
    this.state = 'connecting';
    this.nextId = 1;
    this.streams = new Map();
    this.queue = new WriteQueue();
    this.pendingBytes = 0;
    this.queuedTotal = 0;
    this._onOpen = onOpen;
    this._onClose = onClose;
    this._flushScheduled = false;
    this._drainTimer = null;
    this._wasCongested = false;

    // 第一条控制消息固定为 HELLO（通道 0）
    this.queue.pushCtl(encodeCarrier(OP_HELLO, 0, encoder.encode(JSON.stringify({ v: 2, win: this.win, max: this.maxStreams }))));

    const ws = new WsCtor(url);
    ws.binaryType = 'arraybuffer';
    this.ws = ws;

    ws.onopen = () => {
      if (this.state === 'closed') {
        try {
          ws.close();
        } catch {}
        return;
      }
      this.state = 'open';
      this._flush();
      this._onOpen?.(this);
    };

    ws.onmessage = (ev) => {
      if (this.state === 'closed') return;
      if (ev.data instanceof ArrayBuffer || ArrayBuffer.isView(ev.data)) {
        this._onIncoming(ev.data);
      } else if (typeof Blob !== 'undefined' && ev.data instanceof Blob) {
        ev.data.arrayBuffer().then((buf) => {
          if (this.state !== 'closed') this._onIncoming(buf);
        }, () => {});
      }
    };

    ws.onerror = () => {
      // 浏览器和假 WS 在 onerror 后通常会跟 onclose；这里留给 onclose 统一清理
    };

    ws.onclose = (ev) => {
      this._shutdown(ev?.reason || 'disconnected');
    };
  }

  get streamCount() {
    return this.streams.size;
  }

  isCongested() {
    const wsBuf = typeof this.ws?.bufferedAmount === 'number' ? this.ws.bufferedAmount : 0;
    return this.pendingBytes + wsBuf > CONN_HIGH;
  }

  /** 开一条通道（默认 label='r'，优先级 0..3，可选 deadline 毫秒）。 */
  open({ label = 'r', prio = PRIO.view, deadline } = {}) {
    if (this.state === 'closed') throw new TypeError('连接已断开');
    if (this.streams.size >= this.peerMax) throw new TypeError('通道数量达到上限');
    const id = this.nextId;
    this.nextId = id >= 0xfffffffd ? 1 : id + 2;
    const p = parsePrio(prio);
    const stream = new MuxStream(this, id, p, this.peerWin);
    this.streams.set(id, stream);
    const meta = { l: label, p };
    if (typeof deadline === 'number' && Number.isFinite(deadline) && deadline > 0) {
      meta.d = Math.round(deadline);
    }
    this._pushCtl(encodeCarrier(OP_OPEN, id, encoder.encode(JSON.stringify(meta))));
    return stream;
  }

  /** 主动关闭会话。 */
  close() {
    const ws = this.ws;
    this._shutdown('closed');
    try {
      if (ws && (ws.readyState === 0 || ws.readyState === 1)) ws.close();
    } catch {}
  }

  _removeStream(id) {
    const s = this.streams.get(id);
    if (!s) return false;
    this.streams.delete(id);
    this.queuedTotal = Math.max(0, this.queuedTotal - s.queuedBytes);
    s.queuedBytes = 0;
    return true;
  }

  _pushCtl(frame) {
    if (this.state === 'closed') return;
    this.queue.pushCtl(frame);
    this._scheduleFlush();
  }

  _pushData(prio, frame, bytes, streamId, op) {
    if (this.state === 'closed') return;
    this.pendingBytes += bytes;
    if (this.isCongested()) this._wasCongested = true;
    this.queue.pushData(prio, frame, bytes, streamId, op);
    this._scheduleFlush();
  }

  _dropStreamData(streamId) {
    const dropped = this.queue.dropStreamData(streamId);
    if (dropped > 0) this._written(dropped);
  }

  _scheduleFlush() {
    if (this.state !== 'open' || this._flushScheduled) return;
    this._flushScheduled = true;
    queueMicrotask(() => {
      this._flushScheduled = false;
      this._flush();
    });
  }

  _flush() {
    if (this.state !== 'open' || !this.ws || this.ws.readyState !== 1) return;
    while (this.queue.size > 0) {
      const wsBuf = typeof this.ws.bufferedAmount === 'number' ? this.ws.bufferedAmount : 0;
      // 底层 WS 缓冲过高时暂停发数据帧，但控制帧（CREDIT / CANCEL / OPEN）仍立即发
      if (wsBuf > CONN_HIGH && this.queue.ctl.length === 0) {
        this._wasCongested = true;
        this._armDrain();
        return;
      }
      const item = this.queue.pop();
      if (!item) break;
      try {
        this.ws.send(item.frame);
      } catch {
        this._shutdown('send_failed');
        return;
      }
      if (item.bytes > 0) this._written(item.bytes);
    }
    this._checkLowWater();
  }

  _armDrain() {
    if (this._drainTimer !== null) return;
    this._drainTimer = setTimeout(() => {
      this._drainTimer = null;
      this._flush();
    }, 10);
  }

  _written(n) {
    this.pendingBytes = Math.max(0, this.pendingBytes - n);
    this._checkLowWater();
  }

  _checkLowWater() {
    const wsBuf = typeof this.ws?.bufferedAmount === 'number' ? this.ws.bufferedAmount : 0;
    if (this._wasCongested) {
      if (this.pendingBytes + wsBuf <= CONN_LOW) {
        this._wasCongested = false;
        for (const s of this.streams.values()) s._wakeSendReady();
      } else if (this.state === 'open') {
        // 写队列已空但底层 WS 缓冲仍在 CONN_LOW 之上时，必须续订 drain 定时器防止挂起的流永久死锁
        this._armDrain();
      }
    }
  }

  _onIncoming(buf) {
    const msg = decodeCarrier(buf);
    if (!msg) return;
    const { op, id, payload } = msg;
    this.lastRx = Date.now();
    switch (op) {
      case OP_HELLO: {
        // 严格一次性协商，防止重复 HELLO 无限增发窗口或逆向降窗
        if (this.helloReceived) break;
        try {
          const v = JSON.parse(decoder.decode(payload));
          if (v && typeof v === 'object') {
            this.helloReceived = true;
            this.peerHello = v;
            if (typeof v.win === 'number' && Number.isFinite(v.win) && v.win > 0) {
              const prevWin = this.peerWin;
              this.peerWin = Math.min(this.win, Math.max(LEGACY_WIN, Math.floor(v.win)));
              if (this.peerWin > prevWin) {
                const delta = this.peerWin - prevWin;
                for (const s of this.streams.values()) s._addCredit(delta);
              }
            }
            if (typeof v.max === 'number' && Number.isFinite(v.max) && v.max >= 1) {
              this.peerMax = Math.min(this.maxStreams, Math.floor(v.max));
            }
          }
        } catch {}
        break;
      }
      case OP_MSG: {
        const s = this.streams.get(id);
        if (s) s._onIncomingMsg(payload);
        break;
      }
      case OP_CREDIT: {
        if (payload.byteLength >= 4) {
          const raw = new DataView(payload.buffer, payload.byteOffset, payload.byteLength).getUint32(0, false);
          const n = Math.min(raw, this.peerWin);
          const s = this.streams.get(id);
          if (s) s._addCredit(n);
        }
        break;
      }
      case OP_CLOSE:
      case OP_CANCEL: {
        const s = this.streams.get(id);
        if (s) {
          this._removeStream(id);
          const reason = op === OP_CANCEL && payload.byteLength ? decoder.decode(payload) : null;
          s._onRemoteClose(op === OP_CANCEL, reason);
        }
        break;
      }
      default:
        break;
    }
  }

  _shutdown(reason) {
    if (this.state === 'closed') return;
    this.state = 'closed';
    if (this._drainTimer !== null) {
      clearTimeout(this._drainTimer);
      this._drainTimer = null;
    }
    this.queue.clear();
    this.pendingBytes = 0;
    this.queuedTotal = 0;
    const list = [...this.streams.values()];
    this.streams.clear();
    for (const s of list) s._onDisconnect();
    this._onClose?.(reason, this);
  }
}
