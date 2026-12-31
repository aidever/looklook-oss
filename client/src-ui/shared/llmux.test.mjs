import assert from 'node:assert/strict';
import test from 'node:test';

import {
  CREDIT_STEP,
  MuxSession,
  OP_CANCEL,
  OP_CLOSE,
  OP_CREDIT,
  OP_HELLO,
  OP_MSG,
  OP_OPEN,
  PRIO,
  WIN,
  WriteQueue,
  decodeCarrier,
  encodeCarrier,
  encodeCtl,
  encodeData,
  parseFrame,
} from './llmux.js';

const dec = new TextDecoder();
const enc = new TextEncoder();

class FakeWebSocket {
  constructor(url) {
    this.url = url;
    this.readyState = 0;
    this.binaryType = 'blob';
    this.bufferedAmount = 0;
    this.sent = [];
    FakeWebSocket.last = this;
  }

  open() {
    this.readyState = 1;
    this.onopen?.({});
  }

  send(data) {
    if (this.readyState !== 1) throw new Error('not open');
    this.sent.push(new Uint8Array(data));
  }

  receive(bytes) {
    const ab = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
    this.onmessage?.({ data: ab });
  }

  close(code = 1000, reason = '') {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.({ code, reason });
  }
}

const flushMicrotasks = () => new Promise((r) => setTimeout(r, 0));

test('carrier and inner frame encode/decode roundtrip', () => {
  const carrier = encodeCarrier(OP_MSG, 0x12345678, new Uint8Array([1, 2, 3]));
  const parsed = decodeCarrier(carrier);
  assert.equal(parsed.op, OP_MSG);
  assert.equal(parsed.id, 0x12345678);
  assert.deepEqual([...parsed.payload], [1, 2, 3]);
  assert.equal(decodeCarrier(new Uint8Array([1, 2, 3, 4])), null);

  const ctl = encodeCtl({ t: 'req', m: 'GET', p: '/api/ping', h: [] });
  assert.deepEqual(parseFrame(ctl), { type: 'ctl', data: { t: 'req', m: 'GET', p: '/api/ping', h: [] } });

  const bin = encodeData(new Uint8Array([9, 8]));
  const binParsed = parseFrame(bin);
  assert.equal(binParsed.type, 'data');
  assert.equal(binParsed.text, false);
  assert.equal(binParsed.more, false);
  assert.deepEqual([...binParsed.data], [9, 8]);

  const txt = encodeData('hi', { text: true, more: true });
  const txtParsed = parseFrame(txt);
  assert.equal(txtParsed.type, 'data');
  assert.equal(txtParsed.text, true);
  assert.equal(txtParsed.more, true);
  assert.equal(dec.decode(txtParsed.data), 'hi');

  assert.equal(parseFrame(new Uint8Array([])), null);
  assert.equal(parseFrame(new Uint8Array([0x00, 0x31])), null); // JSON primitive, not object
  assert.equal(parseFrame(new Uint8Array([0x07, 1])), null);
});

test('WriteQueue prioritizes ctl > interactive > view > background and shares 1:4 with bulk', () => {
  const q = new WriteQueue();
  for (let i = 0; i < 10; i++) {
    q.pushData(PRIO.bulk, new Uint8Array([3, i]), 1);
    q.pushData(PRIO.view, new Uint8Array([1, i]), 1);
  }
  q.pushData(PRIO.background, new Uint8Array([2, 0]), 1);
  q.pushData(PRIO.interactive, new Uint8Array([0, 0]), 1);
  q.pushCtl(new Uint8Array([9]));

  assert.equal(q.pop().frame[0], 9, '控制帧最先');
  assert.equal(q.pop().frame[0], 0, 'interactive 先于 view');

  const rest = [];
  let item;
  while ((item = q.pop())) rest.push(item.frame[0]);
  // 紧接着 3 个 view（加上前面的 interactive 凑够 4 个非 bulk），然后 1 个 bulk，再 4 个 view、1 个 bulk…
  assert.deepEqual(rest.slice(0, 10), [1, 1, 1, 3, 1, 1, 1, 1, 3, 1]);
  assert.equal(rest.filter((x) => x === 3).length, 10);
  // background 排在所有 view 之后，但不会饿死 bulk
  assert.ok(rest.indexOf(2) > rest.lastIndexOf(1));
});

test('MuxSession sends HELLO first, allocates odd stream ids, and handles credit flow control', async () => {
  const sess = new MuxSession('ws://127.0.0.1/api/mux', { WebSocket: FakeWebSocket });
  const ws = FakeWebSocket.last;
  assert.equal(ws.binaryType, 'arraybuffer');
  ws.open();

  assert.equal(ws.sent.length, 1);
  const hello = decodeCarrier(ws.sent[0]);
  assert.equal(hello.op, OP_HELLO);
  assert.equal(hello.id, 0);
  assert.deepEqual(JSON.parse(dec.decode(hello.payload)), { v: 2, win: WIN, max: 512 });

  const s1 = sess.open({ label: 'r', prio: 'interactive', deadline: 5000 });
  const s2 = sess.open({ label: 'r', prio: 'bulk' });
  assert.equal(s1.id, 1);
  assert.equal(s2.id, 3);
  await flushMicrotasks();

  const open1 = decodeCarrier(ws.sent[1]);
  assert.equal(open1.op, OP_OPEN);
  assert.equal(open1.id, 1);
  assert.deepEqual(JSON.parse(dec.decode(open1.payload)), { l: 'r', p: 0, d: 5000 });

  // 接收流控：收到超过 CREDIT_STEP 但上层不读时绝不补发 CREDIT
  const beforeCredit = ws.sent.length;
  const big = new Uint8Array(70 * 1024);
  ws.receive(encodeCarrier(OP_MSG, s1.id, big));
  ws.receive(encodeCarrier(OP_MSG, s1.id, big));
  await flushMicrotasks();
  assert.equal(ws.sent.length, beforeCredit, '上层未读走数据时不能补发 CREDIT');

  // 上层读走第一块（70 KiB < 128 KiB）：仍不补发
  const r1 = await s1.read();
  assert.equal(r1.byteLength, big.byteLength);
  await flushMicrotasks();
  assert.equal(ws.sent.length, beforeCredit);

  // 上层读走第二块（累计 140 KiB >= 128 KiB）：立即补发 CREDIT(140 KiB)
  const r2 = await s1.read();
  assert.equal(r2.byteLength, big.byteLength);
  await flushMicrotasks();
  const creditMsg = decodeCarrier(ws.sent[ws.sent.length - 1]);
  assert.equal(creditMsg.op, OP_CREDIT);
  assert.equal(creditMsg.id, s1.id);
  const creditVal = new DataView(creditMsg.payload.buffer, creditMsg.payload.byteOffset, 4).getUint32(0, false);
  assert.equal(creditVal, big.byteLength * 2);
  assert.ok(creditVal >= CREDIT_STEP);

  // 发送流控：发满一个窗口后下一次 send 等待对端 CREDIT
  const chunk = new Uint8Array(64 * 1024);
  for (let i = 0; i < 4; i++) {
    await s2.send(chunk);
  }
  let fifthDone = false;
  const fifth = s2.send(chunk).then(() => {
    fifthDone = true;
  });
  await flushMicrotasks();
  assert.equal(fifthDone, false, '额度耗尽后必须等待对端 CREDIT');

  // 对端补发 128 KiB 额度 → 第五块立刻发出
  const grant = new Uint8Array(4);
  new DataView(grant.buffer).setUint32(0, CREDIT_STEP, false);
  ws.receive(encodeCarrier(OP_CREDIT, s2.id, grant));
  await fifth;
  assert.equal(fifthDone, true);

  sess.close();
});

test('MuxStream CANCEL jumps ahead and drops unsent data; CLOSE drains queued reads', async () => {
  const sess = new MuxSession('ws://127.0.0.1/api/mux', { WebSocket: FakeWebSocket });
  const ws = FakeWebSocket.last;
  ws.open();

  const s1 = sess.open({ label: 'r', prio: 'bulk' });
  const s2 = sess.open({ label: 'r', prio: 'view' });
  await flushMicrotasks();
  ws.sent.length = 0;

  // 在同一个同步 tick 里先排数据帧，然后 cancel s1 → 应丢弃 s1 未发的 MSG，直接发 CANCEL
  s1.send(encodeData(new Uint8Array([1, 2, 3])));
  s1.cancel('user_abort');
  s2.send(encodeData(new Uint8Array([4, 5])));
  s2.close();
  await flushMicrotasks();

  const ops = ws.sent.map((b) => {
    const c = decodeCarrier(b);
    return { op: c.op, id: c.id, payload: dec.decode(c.payload) };
  });
  assert.equal(ops[0].op, OP_CANCEL);
  assert.equal(ops[0].id, s1.id);
  assert.equal(ops[0].payload, 'user_abort');
  // s1 的 MSG 被丢弃；s2 的 MSG 在 CLOSE 之前
  assert.equal(ops.filter((x) => x.id === s1.id && x.op === OP_MSG).length, 0);
  assert.equal(ops[1].op, OP_MSG);
  assert.equal(ops[1].id, s2.id);
  assert.equal(ops[2].op, OP_CLOSE);
  assert.equal(ops[2].id, s2.id);

  // 对端先发数据再发 CLOSE：上层应能读完已到达的数据再拿到 null
  const s3 = sess.open({ label: 'r', prio: 'view' });
  ws.receive(encodeCarrier(OP_MSG, s3.id, encodeData(enc.encode('hello'))));
  ws.receive(encodeCarrier(OP_CLOSE, s3.id));
  const m1 = await s3.read();
  assert.equal(dec.decode(parseFrame(m1).data), 'hello');
  assert.equal(await s3.read(), null);

  // 对端发 CANCEL 带原因
  const s4 = sess.open({ label: 'r', prio: 'view' });
  ws.receive(encodeCarrier(OP_CANCEL, s4.id, enc.encode('deadline')));
  assert.equal(await s4.read(), null);
  assert.equal(s4.cancelled, true);
  assert.equal(s4.cancelReason, 'deadline');

  sess.close();
});

test('MuxSession negotiates larger window from peer HELLO and tops up open streams', async () => {
  const sess = new MuxSession('ws://127.0.0.1/api/mux', { WebSocket: FakeWebSocket });
  const ws = FakeWebSocket.last;
  ws.open();

  // HELLO 到达前按旧窗口（256 KiB）
  const s1 = sess.open({ label: 'r', prio: 'bulk' });
  assert.equal(s1.sendAvail, 262144);

  // 对端发来 4 MiB HELLO 后，已开通道和新开通道都升级到 4 MiB
  ws.receive(encodeCarrier(OP_HELLO, 0, enc.encode(JSON.stringify({ v: 2, win: WIN, max: 512 }))));
  assert.equal(sess.peerWin, WIN);
  assert.equal(s1.sendAvail, WIN);

  const s2 = sess.open({ label: 'r', prio: 'bulk' });
  assert.equal(s2.sendAvail, WIN);

  // 重复发送大小交替的 HELLO 绝不能再次增发额度或降窗
  ws.receive(encodeCarrier(OP_HELLO, 0, enc.encode(JSON.stringify({ v: 2, win: 262144, max: 512 }))));
  ws.receive(encodeCarrier(OP_HELLO, 0, enc.encode(JSON.stringify({ v: 2, win: WIN, max: 512 }))));
  assert.equal(sess.peerWin, WIN);
  assert.equal(s1.sendAvail, WIN);
  assert.equal(s2.sendAvail, WIN);

  sess.close();
});
