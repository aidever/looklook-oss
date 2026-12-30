import assert from 'node:assert/strict';
import test from 'node:test';

import {
  CHUNK,
  CREDIT_STEP,
  OP_CANCEL,
  OP_CLOSE,
  OP_CREDIT,
  OP_HELLO,
  OP_MSG,
  OP_OPEN,
  WIN,
  decodeCarrier,
  encodeCarrier,
  encodeCtl,
  encodeData,
  parseFrame,
} from './llmux.js';
import { createTransport } from './transport.js';
import { consoleHost } from './consoleHost.js';

const enc = new TextEncoder();
const dec = new TextDecoder();

/** 模拟 `/api/mux` 服务端的假 WebSocket 工厂，按通道分发 req/data/end 与流控。 */
function createMockMuxServer(handler) {
  const sockets = [];

  class MockWS {
    constructor(url) {
      this.url = url;
      this.readyState = 0;
      this.binaryType = 'blob';
      this.bufferedAmount = 0;
      this.streams = new Map();
      this.receivedFrames = [];
      this.cancelled = [];
      sockets.push(this);

      queueMicrotask(() => {
        if (this.readyState !== 0) return;
        if (handler.shouldFail?.(sockets.length, this)) {
          this.readyState = 3;
          this.onerror?.({});
          this.onclose?.({ code: 1006, reason: 'fail' });
          return;
        }
        this.readyState = 1;
        this.onopen?.({});
        // 服务端也先发 HELLO
        this.pushToClient(encodeCarrier(OP_HELLO, 0, enc.encode(JSON.stringify({ v: 2, win: WIN, max: 512 }))));
      });
    }

    pushToClient(bytes) {
      if (this.readyState !== 1) return;
      const ab = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
      this.onmessage?.({ data: ab });
    }

    sendCredit(id, n) {
      const b = new Uint8Array(4);
      new DataView(b.buffer).setUint32(0, n, false);
      this.pushToClient(encodeCarrier(OP_CREDIT, id, b));
    }

    send(data) {
      const bytes = new Uint8Array(data);
      const msg = decodeCarrier(bytes);
      if (!msg) return;
      this.receivedFrames.push(msg);

      if (msg.op === OP_OPEN) {
        const meta = JSON.parse(dec.decode(msg.payload));
        const st = {
          id: msg.id,
          meta,
          req: null,
          bodyChunks: [],
          rxBytes: 0,
          ended: false,
          cancelled: false,
          creditsFromClient: [],
          ws: this,
          sendRes: (status, headers = []) => {
            this.pushToClient(encodeCarrier(OP_MSG, msg.id, encodeCtl({ t: 'res', s: status, h: headers })));
          },
          sendData: (chunk) => {
            this.pushToClient(encodeCarrier(OP_MSG, msg.id, encodeData(chunk)));
          },
          sendEnd: () => {
            this.pushToClient(encodeCarrier(OP_MSG, msg.id, encodeCtl({ t: 'end' })));
            this.pushToClient(encodeCarrier(OP_CLOSE, msg.id));
          },
        };
        this.streams.set(msg.id, st);
        handler.onOpen?.(st, this);
        return;
      }

      const st = this.streams.get(msg.id);
      if (!st) return;

      if (msg.op === OP_CANCEL) {
        st.cancelled = true;
        this.cancelled.push({ id: msg.id, reason: dec.decode(msg.payload) });
        handler.onCancel?.(st, dec.decode(msg.payload), this);
        this.streams.delete(msg.id);
        return;
      }

      if (msg.op === OP_CLOSE) {
        this.streams.delete(msg.id);
        return;
      }

      if (msg.op === OP_CREDIT && msg.payload.byteLength >= 4) {
        const n = new DataView(msg.payload.buffer, msg.payload.byteOffset, 4).getUint32(0, false);
        st.creditsFromClient.push(n);
        handler.onClientCredit?.(st, n, this);
        return;
      }

      if (msg.op === OP_MSG) {
        const f = parseFrame(msg.payload);
        st.rxBytes += msg.payload.byteLength;
        if (f?.type === 'ctl' && f.data.t === 'req') {
          st.req = f.data;
          handler.onReq?.(st, this);
        } else if (f?.type === 'data') {
          st.bodyChunks.push(new Uint8Array(f.data));
          handler.onBodyChunk?.(st, f.data, this);
        } else if (f?.type === 'ctl' && f.data.t === 'end') {
          st.ended = true;
          handler.onEnd?.(st, this);
        }
      }
    }

    drop() {
      if (this.readyState === 3) return;
      this.readyState = 3;
      this.onclose?.({ code: 1006, reason: 'dropped' });
    }

    close(code = 1000, reason = '') {
      if (this.readyState === 3) return;
      this.readyState = 3;
      this.onclose?.({ code, reason });
    }
  }

  return { MockWS, sockets };
}

test('an approval revoked while mux awaits a device check never opens a stream', async t => {
  const sent=[];
  const { MockWS, sockets } = createMockMuxServer({onReq(st){sent.push(st.req.p);st.sendRes(204,[]);st.sendEnd()}});
  const tr = createTransport({ url:'ws://127.0.0.1/api/mux', WebSocket:MockWS, rtcMode:false });
  t.after(()=>{tr.destroy();delete consoleHost.beforeStream});
  const pending=Promise.withResolvers(), checked=Promise.withResolvers();
  consoleHost.beforeStream=()=>{pending.resolve();return checked.promise};
  let allowed=true;
  const beforeSend=()=>{if(!allowed)throw Object.assign(Error('cancelled'),{code:'REQUEST_NOT_SENT'})};
  const write=tr.muxFetch('/api/instances/a/chat/plan',{method:'POST',body:'{}',headers:{'X-LL-Device':'B'},beforeSend});
  await pending.promise;
  allowed=false;
  checked.resolve();
  await assert.rejects(write,{code:'REQUEST_NOT_SENT'});
  assert.deepEqual(sent,[]);
  assert.equal(sockets.length,1);
  assert.equal(sockets[0].streams.size,0);
});

test('device check blocks a stale mux request before opening a stream, without replaying a write', async t => {
  const sent = [], checked = [];
  const { MockWS } = createMockMuxServer({
    onEnd(st) {
      sent.push(st.req.p);
      st.sendRes(204, []);
      st.sendEnd();
    },
  });
  const tr = createTransport({ url: 'ws://127.0.0.1/api/mux', WebSocket: MockWS, rtcMode: false });
  t.after(() => { tr.destroy(); delete consoleHost.beforeStream; });
  consoleHost.beforeStream = async (path, pairs) => {
    const device = new Headers(pairs).get('X-LL-Device');
    checked.push([path, device]);
    if (device !== 'connected') return new Response(null, { status: 409 });
  };
  const post = { method: 'POST', body: '{}', headers: { 'x-ll-device': 'old' } };
  assert.equal((await tr.muxFetch('/api/fs/write', post)).status, 409);
  assert.equal((await tr.muxFetch('/api/fs/read?__lldev=old')).status, 409);
  assert.equal((await tr.muxFetch('/api/fs/list', { headers: { 'X-LL-Device': 'connected' } })).status, 204);
  assert.equal((await tr.muxFetch('/api/status')).status, 204);
  assert.deepEqual(checked, [['/api/fs/write', 'old'], ['/api/fs/read?__lldev=old', null], ['/api/fs/list', 'connected']]);
  assert.deepEqual(sent, ['/api/fs/list', '/api/status']);
});

test('muxFetch GET/POST/FormData/204 roundtrip with lazy connect and prio/deadline headers', async () => {
  const seen = [];
  const { MockWS, sockets } = createMockMuxServer({
    onEnd(st) {
      seen.push({ meta: st.meta, req: st.req, bodyLen: st.bodyChunks.reduce((a, c) => a + c.byteLength, 0) });
      if (st.req.p === '/api/ping') {
        st.sendRes(204, []);
        st.sendEnd();
        return;
      }
      if (st.req.p === '/api/echo') {
        const total = st.bodyChunks.reduce((a, c) => a + c.byteLength, 0);
        const body = new Uint8Array(total);
        let off = 0;
        for (const c of st.bodyChunks) {
          body.set(c, off);
          off += c.byteLength;
        }
        st.sendRes(200, [['content-type', 'application/json']]);
        st.sendData(enc.encode(JSON.stringify({ method: st.req.m, headers: st.req.h, body: dec.decode(body) })));
        st.sendEnd();
        return;
      }
      if (st.req.p === '/api/upload') {
        const ct = st.req.h.find(([k]) => k.toLowerCase() === 'content-type')?.[1] ?? '';
        const text = st.bodyChunks.map((c) => dec.decode(c)).join('');
        st.sendRes(200, [['content-type', 'application/json']]);
        st.sendData(enc.encode(JSON.stringify({ ct, hasField: text.includes('hello-form') })));
        st.sendEnd();
      }
    },
  });

  const tr = createTransport({ url: 'ws://127.0.0.1/api/mux', WebSocket: MockWS, rtcMode: false });
  assert.equal(tr.isAvailable(), true);
  assert.equal(sockets.length, 0, '懒连接：发请求前不建 WebSocket');

  // GET 往返
  const r1 = await tr.muxFetch('/api/echo', {
    method: 'GET',
    headers: { Cookie: 'secret=1', Origin: 'http://evil', 'X-LL-Device': 'devB' },
    prio: 'background',
    deadline: 10000,
  });
  assert.equal(r1.status, 200);
  const j1 = await r1.json();
  assert.equal(j1.method, 'GET');
  assert.equal(sockets.length, 1);
  assert.equal(seen[0].req.z, typeof DecompressionStream === 'function' ? 'gzip' : undefined);
  assert.deepEqual(seen[0].meta, { l: 'r', p: 2, d: 10000 });
  const hMap = Object.fromEntries(j1.headers.map(([k, v]) => [k.toLowerCase(), v]));
  assert.equal(hMap.cookie, undefined);
  assert.equal(hMap.origin, undefined);
  assert.equal(hMap['x-ll-device'], 'devB');
  assert.equal(hMap['x-ll-prio'], 'background');
  assert.equal(hMap['x-ll-deadline'], '10000');

  // 204 无响应体状态码不报错
  const r204 = await tr.muxFetch('/api/ping');
  assert.equal(r204.status, 204);

  // POST 字符串
  const r2 = await tr.muxFetch('/api/echo', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ a: 1 }),
  });
  const j2 = await r2.json();
  assert.equal(j2.method, 'POST');
  assert.equal(j2.body, '{"a":1}');
  assert.equal(seen[2].meta.p, 0, 'POST 默认 interactive(0)');

  // FormData 自动带 multipart Content-Type 与字节
  const fd = new FormData();
  fd.append('note', 'hello-form');
  const r3 = await tr.muxFetch('/api/upload', { method: 'POST', body: fd });
  const j3 = await r3.json();
  assert.match(j3.ct, /^multipart\/form-data;\s*boundary=/);
  assert.equal(j3.hasField, true);

  tr.destroy();
});

test('upload larger than one window waits for server CREDIT and splits chunks <= 64 KiB', async () => {
  let activeStream = null;
  const chunkSizes = [];
  let rxSinceCredit = 0;

  const { MockWS } = createMockMuxServer({
    onReq(st) {
      activeStream = st;
    },
    onBodyChunk(st, chunk) {
      chunkSizes.push(chunk.byteLength);
      rxSinceCredit += chunk.byteLength + 1;
    },
    onEnd(st) {
      const total = st.bodyChunks.reduce((a, c) => a + c.byteLength, 0);
      st.sendRes(200, [['content-type', 'text/plain']]);
      st.sendData(enc.encode(String(total)));
      st.sendEnd();
    },
  });

  const tr = createTransport({ url: 'ws://127.0.0.1/api/mux', WebSocket: MockWS, rtcMode: false });
  const payload = new Uint8Array(WIN + 100_000);
  payload.fill(42);

  let finished = false;
  const p = tr.muxFetch('/api/up', { method: 'POST', body: payload, prio: 'bulk' }).then(async (r) => {
    finished = true;
    return await r.text();
  });

  await new Promise((r) => setTimeout(r, 20));
  assert.equal(finished, false, '未收到服务端 CREDIT 前上传超过一个窗口必须阻塞等待');
  assert.ok(activeStream && !activeStream.ended);
  assert.ok(chunkSizes.every((n) => n <= CHUNK), '每帧数据不超过 64 KiB');

  // 服务端补发额度 → 上传继续完成
  activeStream.ws.sendCredit(activeStream.id, WIN);
  const totalStr = await p;
  assert.equal(Number(totalStr), payload.byteLength);
  assert.ok(rxSinceCredit >= payload.byteLength);

  tr.destroy();
});

test('download backpressure sends CREDIT only when ReadableStream is read', async () => {
  let srvStream = null;
  const { MockWS } = createMockMuxServer({
    onEnd(st) {
      srvStream = st;
      st.sendRes(200, [['content-type', 'application/octet-stream']]);
      // 立刻推 3 块 60 KiB（180 KiB > 128 KiB），但先不发 end
      for (let i = 0; i < 3; i++) {
        const buf = new Uint8Array(60 * 1024);
        buf.fill(i + 1);
        st.sendData(buf);
      }
    },
  });

  const tr = createTransport({ url: 'ws://127.0.0.1/api/mux', WebSocket: MockWS, rtcMode: false });
  const res = await tr.muxFetch('/api/stream');
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(srvStream.creditsFromClient.length, 0, '未读取 Response.body 前不补发 CREDIT');

  const reader = res.body.getReader();
  let got = 0;
  for (let i = 0; i < 3; i++) {
    const { value } = await reader.read();
    got += value.byteLength;
  }
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(got, 3 * 60 * 1024);
  assert.ok(srvStream.creditsFromClient.length >= 1, '上层读走超过 128 KiB 后补发 CREDIT');
  assert.ok(srvStream.creditsFromClient.reduce((a, b) => a + b, 0) >= CREDIT_STEP);

  srvStream.sendEnd();
  assert.equal((await reader.read()).done, true);
  tr.destroy();
});

test('AbortSignal sends CANCEL and rejects with AbortError', async () => {
  let cancelled = null;
  const { MockWS } = createMockMuxServer({
    onCancel(st, reason) {
      cancelled = { id: st.id, reason };
    },
  });

  const tr = createTransport({ url: 'ws://127.0.0.1/api/mux', WebSocket: MockWS, rtcMode: false });
  const ctrl = new AbortController();
  const p = tr.muxFetch('/api/slow', { signal: ctrl.signal });
  await new Promise((r) => setTimeout(r, 15));
  ctrl.abort();

  await assert.rejects(p, (e) => e.name === 'AbortError');
  await new Promise((r) => setTimeout(r, 10));
  assert.ok(cancelled, 'Abort 后应发送 OP_CANCEL');
  tr.destroy();
});

test('disconnect auto-retries GET once and throws TypeError for POST', async () => {
  let getCalls = 0;
  const { MockWS } = createMockMuxServer({
    onEnd(st, ws) {
      if (st.req.p === '/api/get-retry') {
        getCalls += 1;
        if (getCalls === 1) {
          ws.drop();
          return;
        }
        st.sendRes(200, [['content-type', 'text/plain']]);
        st.sendData(enc.encode('recovered'));
        st.sendEnd();
      } else if (st.req.p === '/api/post-fail') {
        ws.drop();
      }
    },
  });

  const tr = createTransport({ url: 'ws://127.0.0.1/api/mux', WebSocket: MockWS, rtcMode: false, backoffBaseMs: 15, backoffMaxMs: 60 });
  const res = await tr.muxFetch('/api/get-retry');
  assert.equal(await res.text(), 'recovered');
  assert.equal(getCalls, 2);

  await assert.rejects(tr.muxFetch('/api/post-fail', { method: 'POST', body: '{}' }), TypeError);
  tr.destroy();
});

test('3 consecutive initial failures enter fallback mode and 60s probe restores mux', async () => {
  let allowConnect = false;
  const modes = [];
  const { MockWS } = createMockMuxServer({
    shouldFail() {
      return !allowConnect;
    },
    onEnd(st) {
      st.sendRes(200, []);
      st.sendData(enc.encode('ok'));
      st.sendEnd();
    },
  });

  const tr = createTransport({
    url: 'ws://127.0.0.1/api/mux',
    WebSocket: MockWS,
    rtcMode: false,
    backoffBaseMs: 10,
    backoffMaxMs: 30,
    probeMs: 40,
  });
  tr.onModeChange((m) => modes.push(m));

  await assert.rejects(tr.muxFetch('/api/a'), TypeError);
  // 等待自动重试完成第 3 次失败 → 进入退路模式
  await new Promise((r) => setTimeout(r, 80));
  assert.equal(tr.mode(), 'fallback');
  assert.equal(tr.isAvailable(), false);
  assert.deepEqual(modes, ['fallback']);

  // 服务端恢复后，定时探测应切回 mux
  allowConnect = true;
  await new Promise((r) => setTimeout(r, 90));
  assert.equal(tr.mode(), 'mux');
  assert.equal(tr.isAvailable(), true);
  assert.deepEqual(modes, ['fallback', 'mux']);

  const r = await tr.muxFetch('/api/a');
  assert.equal(await r.text(), 'ok');
  tr.destroy();
});

test('muxEventSource parses SSE events, reconnects with Last-Event-ID, and closes on 4xx', async () => {
  let attempts = 0;
  const lastIds = [];
  const { MockWS } = createMockMuxServer({
    onEnd(st) {
      if (st.req.p === '/api/events') {
        attempts += 1;
        const lid = st.req.h.find(([k]) => k.toLowerCase() === 'last-event-id')?.[1] ?? '';
        lastIds.push(lid);
        st.sendRes(200, [['content-type', 'text/event-stream']]);
        if (attempts === 1) {
          // 跨块拆分 + 注释 + 多行 data + id + 命名事件
          st.sendData(enc.encode(': keepalive\n\nid: 7\nevent: snapshot\ndata: line1\n'));
          st.sendData(enc.encode('data: line2\r\n\r\ndata: plain\n\n'));
          // 服务端结束流，触发重连
          st.sendEnd();
        } else {
          st.sendData(enc.encode('event: status\ndata: {"ok":true}\n\n'));
        }
      } else if (st.req.p === '/api/events-404') {
        st.sendRes(404, [['content-type', 'application/json']]);
        st.sendData(enc.encode('{"error":{"code":"NOT_FOUND"}}'));
        st.sendEnd();
      }
    },
  });

  const tr = createTransport({ url: 'ws://127.0.0.1/api/mux', WebSocket: MockWS, rtcMode: false, sseRetryMs: 25 });
  const got = [];
  let opens = 0;
  let errors = 0;

  const es = tr.muxEventSource('/api/events');
  assert.equal(es.readyState, es.CONNECTING);
  es.onopen = () => {
    opens += 1;
  };
  es.onerror = () => {
    errors += 1;
  };
  es.onmessage = (e) => got.push({ type: 'message', data: e.data, id: e.lastEventId });
  es.addEventListener('snapshot', (e) => got.push({ type: 'snapshot', data: e.data, id: e.lastEventId }));
  es.addEventListener('status', (e) => got.push({ type: 'status', data: e.data, id: e.lastEventId }));

  await new Promise((r) => setTimeout(r, 90));
  assert.ok(opens >= 2, '断线后自动重连并再次触发 onopen');
  assert.ok(errors >= 1);
  assert.equal(es.readyState, es.OPEN);
  assert.deepEqual(got, [
    { type: 'snapshot', data: 'line1\nline2', id: '7' },
    { type: 'message', data: 'plain', id: '7' },
    { type: 'status', data: '{"ok":true}', id: '7' },
  ]);
  assert.deepEqual(lastIds.slice(0, 2), ['', '7']);
  es.close();
  assert.equal(es.readyState, es.CLOSED);

  // 4xx → 进入 CLOSED 并触发 onerror，不再重连
  let err404 = 0;
  const es404 = tr.muxEventSource('/api/events-404');
  await new Promise((resolve) => {
    es404.onerror = () => {
      err404 += 1;
      resolve();
    };
  });
  assert.equal(es404.readyState, es404.CLOSED);
  await new Promise((r) => setTimeout(r, 50));
  assert.equal(err404, 1, '4xx 后不再自动重连');

  tr.destroy();
});

test('muxEventSource forwards custom headers (e.g. X-LL-Device) and strips forbidden headers', async () => {
  const seenHeaders = [];
  const { MockWS } = createMockMuxServer({
    onEnd(st) {
      seenHeaders.push(Object.fromEntries(st.req.h.map(([k, v]) => [k.toLowerCase(), v])));
      st.sendRes(200, [['content-type', 'text/event-stream']]);
      st.sendData(enc.encode('event: snapshot\nid: v1\ndata: {"ver":"v1","data":{"ok":1}}\n\n'));
      if (seenHeaders.length === 1) st.sendEnd();
    },
  });

  const tr = createTransport({ url: 'ws://127.0.0.1/api/mux', WebSocket: MockWS, rtcMode: false, sseRetryMs: 20 });
  const got = [];
  const es = tr.muxEventSource('/api/status/events', {
    headers: { 'X-LL-Device': 'devB', 'X-Looklook-Shared': 'x-1', Cookie: 'drop=1' },
  });
  es.addEventListener('snapshot', (e) => got.push(JSON.parse(e.data)));

  await new Promise((r) => setTimeout(r, 70));
  assert.ok(seenHeaders.length >= 2, '断线重连后同样携带自定义请求头');
  for (const h of seenHeaders.slice(0, 2)) {
    assert.equal(h['x-ll-device'], 'devB');
    assert.equal(h['x-looklook-shared'], 'x-1');
    assert.equal(h.accept, 'text/event-stream');
    assert.equal(h.cookie, undefined);
  }
  assert.equal(seenHeaders[1]['last-event-id'], 'v1');
  assert.equal(got[0].ver, 'v1');

  es.close();
  tr.destroy();
});

test('握手无回调会释放等待者，前台恢复跳过退避，事件合并且销毁后不重连', async () => {
  const browser = new EventTarget();
  browser.document = new EventTarget();
  const sockets = [];
  class Stalled {
    readyState = 0;
    constructor() { sockets.push(this); }
    close() { this.readyState = 3; }
  }
  const tr = createTransport({ url: 'ws://localhost/api/mux', WebSocket: Stalled, browser,
    openTimeoutMs: 20, backoffBaseMs: 5000, giveUp: 2 });
  try {
    const online = () => browser.dispatchEvent(new Event('online'));
    online();
    assert.equal(sockets.length, 0);
    await assert.rejects(tr.muxFetch('/post', { method: 'POST' }), TypeError);
    assert.equal(sockets[0].readyState, 3);
    browser.document.hidden = true;
    online();
    assert.equal(sockets.length, 1);
    browser.document.hidden = false;
    browser.document.dispatchEvent(new Event('visibilitychange'));
    online();
    assert.equal(sockets.length, 2);
    sockets[1].onclose({});
    assert.equal(tr.mode(), 'fallback');
    browser.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
    assert.equal(sockets.length, 3);
    tr.destroy();
    online();
    assert.equal(sockets.length, 3);
  } finally { tr.destroy(); }
});

test('已连过的 WebSocket 连续重建失败也能退回 HTTP，再恢复复用', async () => {
  let fail = false;
  const browser = new EventTarget();
  const { MockWS, sockets } = createMockMuxServer({
    shouldFail: () => fail,
    onEnd(st) { st.sendRes(204); st.sendEnd(); },
  });
  const tr = createTransport({ url: 'ws://localhost/api/mux', WebSocket: MockWS, browser, giveUp: 2 });
  try {
    await tr.muxFetch('/ok');
    fail = true;
    sockets[0].close();
    for (let i = 0; i < 2; i++) {
      browser.dispatchEvent(new Event('online'));
      await Promise.resolve();
    }
    assert.equal(tr.mode(), 'fallback');
    fail = false;
    browser.dispatchEvent(new Event('online'));
    await Promise.resolve();
    assert.equal(tr.mode(), 'mux');
  } finally { tr.destroy(); }
});

test('假在线时先验证再创建写通道，探测合并，旧 socket 收不到 POST', async () => {
  const browser = new EventTarget();
  browser.document = new EventTarget();
  const requests = [];
  let probes = 0;
  const { MockWS, sockets } = createMockMuxServer({
    onOpen(st) { if (st.meta.l === 'ctl') probes++; },
    onEnd(st, ws) {
      requests.push([sockets.indexOf(ws), st.req.m]);
      st.sendRes(204);
      st.sendEnd();
    },
  });
  const tr = createTransport({ browser, WebSocket: MockWS, url: 'ws://localhost/api/mux', helloTimeoutMs: 25, backoffBaseMs: 5 });
  try {
    await tr.muxFetch('/ping');
    browser.dispatchEvent(new Event('online'));
    browser.document.dispatchEvent(new Event('visibilitychange'));
    await tr.muxFetch('/input', { method: 'POST', body: '{}' });
    assert.equal(probes, 1);
    assert.deepEqual(requests, [[0, 'GET'], [1, 'POST']]);
    assert.equal(sockets[0].readyState, 3);
  } finally { tr.destroy(); }
});

test('ctl hello 成功或页面转后台时不会关闭可用 socket', async () => {
  const browser = new EventTarget();
  browser.document = new EventTarget();
  let reply = true;
  const { MockWS, sockets } = createMockMuxServer({
    onOpen(st, ws) {
      if (st.meta.l === 'ctl' && reply) ws.pushToClient(encodeCarrier(OP_MSG, st.id, encodeCtl({ t: 'hello' })));
    },
    onEnd(st) { st.sendRes(204); st.sendEnd(); },
  });
  const tr = createTransport({ browser, WebSocket: MockWS, url: 'ws://localhost/api/mux', helloTimeoutMs: 20 });
  try {
    await tr.muxFetch('/ping');
    browser.dispatchEvent(new Event('online'));
    await tr.muxFetch('/write', { method: 'POST' });
    reply = false;
    browser.dispatchEvent(new Event('online'));
    browser.document.hidden = true;
    browser.document.dispatchEvent(new Event('visibilitychange'));
    await new Promise(r => setTimeout(r, 35));
    assert.equal(sockets.length, 1);
    assert.equal(sockets[0].readyState, 1);
    assert.equal([...sockets[0].streams.values()].filter(st => st.meta.l === 'ctl').length, 0);
  } finally { tr.destroy(); }
});

test('socket 恢复就续接 SSE 并携带最新事件位置，不等长重试定时器', { timeout: 2500 }, async () => {
  let resume;
  const resumed = new Promise(resolve => { resume = resolve; });
  const { MockWS, sockets } = createMockMuxServer({
    onEnd(st) {
      st.sendRes(200, [['content-type', 'text/event-stream']]);
      if (sockets.length === 1) st.sendData(enc.encode('id: cursor-1\ndata: first\n\n'));
      else resume(st.req.h);
    },
  });
  const tr = createTransport({ WebSocket: MockWS, url: 'ws://localhost/api/mux', sseRetryMs: 60000, backoffBaseMs: 20 });
  const es = tr.muxEventSource('/events');
  es.onmessage = () => sockets[0].drop();
  try {
    const headers = await resumed;
    assert.equal(headers.find(([k]) => k.toLowerCase() === 'last-event-id')?.[1], 'cursor-1');
    assert.equal(sockets.length, 2);
  } finally { es.close(); tr.destroy(); }
});
