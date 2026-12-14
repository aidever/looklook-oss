import { test } from 'node:test';
import assert from 'node:assert/strict';

import { visibleChatList, watchChatFill } from './chatHistory.js';
import { previewUrls } from './previewUrls.js';
import { publishTermVisibility, watchTermVisibility } from '../../src-term/visibility.js';
import { TermConnection } from '../../src-term/dom/conn.js';
import { DomTerminal } from '../../src-term/dom/view.js';
import { GpuTerminal } from '../../src-term/gpu/view.js';

function animation(t) {
  const queue = new Map();
  let key = 0;
  const original = { requestAnimationFrame: globalThis.requestAnimationFrame, cancelAnimationFrame: globalThis.cancelAnimationFrame };
  globalThis.requestAnimationFrame = (fn) => { queue.set(++key, fn); return key; };
  globalThis.cancelAnimationFrame = (id) => queue.delete(id);
  t.after(() => Object.assign(globalThis, original));
  return () => {
    const list = [...queue.values()];
    queue.clear();
    for (const fn of list) fn();
  };
}

test('short chat: wait for layout; inactive, zero size, hidden document or pane and removed list cannot fetch', (t) => {
  const frame = animation(t);
  let resize;
  const ro = globalThis.ResizeObserver;
  globalThis.ResizeObserver = class {
    constructor(fn) { resize = fn; }
    observe() { resize(); }
    disconnect() { resize = null; }
  };
  t.after(() => { globalThis.ResizeObserver = ro; });
  const doc = new EventTarget();
  const el = { ownerDocument: doc, clientHeight: 0, clientWidth: 800, scrollHeight: 0 };
  let count = 0;
  const stop = watchChatFill(el, () => ++count);
  frame();
  el.clientHeight = el.scrollHeight = 300;
  el.clientWidth = 0;
  resize();
  frame();
  el.clientWidth = 800;
  assert.equal(visibleChatList(el, false), false);
  el.checkVisibility = () => false;
  resize();
  frame();
  el.checkVisibility = () => true;
  resize();
  doc.hidden = true;
  frame();
  assert.equal(count, 0);
  doc.hidden = false;
  doc.dispatchEvent(new Event('visibilitychange'));
  resize();
  frame();
  assert.equal(count, 1);
  el.scrollHeight += 40;
  resize();
  frame();
  assert.equal(count, 1);
  el.scrollHeight--;
  resize();
  stop();
  frame();
  assert.equal(count, 1);
  assert.equal(resize, null);
});

test('preview URL lifetime: aborted loaders cannot create; ordinary and late converter URLs released exactly once', async (t) => {
  const made = t.mock.method(URL, 'createObjectURL', () => 'blob:test');
  const revoked = t.mock.method(URL, 'revokeObjectURL', () => {});
  const current = previewUrls();
  const late = Promise.resolve(new Blob(['slow'])).then(current.create);
  assert.equal(current.create(new Blob(['ready'])), 'blob:test');
  current.dispose();
  current.dispose();
  assert.ok(current.signal.aborted);
  assert.equal(await late, null);
  assert.equal(current.adopt('blob:late-pdf'), null);
  assert.equal(made.mock.callCount(), 1);
  assert.deepEqual(revoked.mock.calls.map(({ arguments: [url] }) => url), ['blob:test', 'blob:late-pdf']);
});

function mockWindow(origin, hash = '') {
  const win = new EventTarget();
  win.document = Object.assign(new EventTarget(), { hidden: false, defaultView: win });
  win.location = { origin, hash, href: origin + '/' };
  win.sent = [];
  win.postMessage = (data, target) => win.sent.push({ data, target });
  win.parent = win;
  return win;
}

const message = (target, source, origin, visible) => target.dispatchEvent(Object.assign(new Event('message'), {
  source, origin, data: { type: 'looklook:visibility', visible },
}));

test('iframe messages: check exact window, declared origin and boolean payload; hidden tab stays hidden on pageshow', () => {
  const parent = mockWindow('https://console.test');
  const child = mockWindow('http://127.0.0.1:1234', '#ll-parent=https%3A%2F%2Fconsole.test');
  child.parent = parent;
  const seen = [];
  const stop = watchTermVisibility((visible) => seen.push(visible), child);
  assert.deepEqual(parent.sent, [{ data: { type: 'looklook:visibility-request' }, target: parent.location.origin }]);
  message(child, {}, parent.location.origin, false);
  message(child, parent, child.location.origin, false);
  message(child, parent, 'null', false);
  message(child, parent, parent.location.origin, 'false');
  assert.deepEqual(seen, [true]);
  message(child, parent, parent.location.origin, false);
  child.document.dispatchEvent(new Event('visibilitychange'));
  child.dispatchEvent(new Event('pageshow'));
  assert.equal(seen.at(-1), false);
  child.document.hidden = true;
  message(child, parent, parent.location.origin, true);
  assert.equal(seen.at(-1), false);
  child.document.hidden = false;
  child.document.dispatchEvent(new Event('visibilitychange'));
  assert.equal(seen.at(-1), true);
  stop();
  message(child, parent, parent.location.origin, false);
  assert.equal(seen.at(-1), true);
});

test('non-embedded terminal or malformed parent never trusts messages, document visibility still applies', () => {
  for (const fragment of ['', '#ll-parent=null', '#ll-parent=*', '#ll-parent=https://example.test/path']) {
    const child = mockWindow('https://console.test', fragment);
    if (fragment) child.parent = mockWindow('https://example.test');
    const seen = [];
    const stop = watchTermVisibility((visible) => seen.push(visible), child);
    message(child, child.parent, child.parent.location.origin, false);
    assert.deepEqual(seen, [true]);
    assert.equal(child.parent.sent.length, 0);
    child.document.hidden = true;
    child.document.dispatchEvent(new Event('visibilitychange'));
    assert.deepEqual(seen, [true, false]);
    stop();
  }
});

test('parent resynchronizes after loading or a trusted ready; no broadcast to unknown or old frames', () => {
  const parent = mockWindow('https://console.test');
  const child = mockWindow('http://127.0.0.1:1234');
  const frame = Object.assign(new EventTarget(), { src: child.location.href, ownerDocument: parent.document, contentWindow: child });
  const stop = publishTermVisibility(frame, true);
  const ready = (source, origin) => parent.dispatchEvent(Object.assign(new Event('message'), {
    source, origin, data: { type: 'looklook:ready' },
  }));
  ready({}, child.location.origin);
  ready(child, parent.location.origin);
  assert.equal(child.sent.length, 1);
  ready(child, child.location.origin);
  frame.dispatchEvent(new Event('load'));
  parent.document.hidden = true;
  parent.document.dispatchEvent(new Event('visibilitychange'));
  stop();
  ready(child, child.location.origin);
  assert.deepEqual(child.sent.map((x) => x.data.visible), [true, true, true, false]);
  assert.ok(child.sent.every((x) => x.target === child.location.origin));
  frame.src = 'about:blank';
  assert.equal(publishTermVisibility(frame, true), undefined);
});

test('hidden transport remembers background preference, replays it after resume and sends hidden state on reconnect', (t) => {
  const win = mockWindow('https://console.test');
  const prev = globalThis.window;
  globalThis.window = win;
  t.after(() => { globalThis.window = prev; });
  win.WebSocket = class extends EventTarget {
    readyState = 1;
    sent = [];
    send(value) { this.sent.push(value); }
  };
  const conn = Object.assign(Object.create(TermConnection.prototype), {
    handlers: {}, view: 0, visibleView: 0, zstd: { reset() {} },
    tc: { view: (v) => v, hello: () => 'hello', pending_inputs: () => 1, pending_input: () => 'key', reset_stream() {} },
    size: { cols: 80, rows: 24 },
  });
  conn.setView(1);
  conn.setVisible(false);
  conn.connect(true);
  conn.socket.dispatchEvent(new Event('open'));
  conn.setView(0);
  conn.setView(1);
  assert.deepEqual(conn.socket.sent, ['hello', 'key', 2]);
  conn.setVisible(true);
  conn.setVisible(true);
  conn.setView(0);
  assert.deepEqual(conn.socket.sent, ['hello', 'key', 2, 1, 0]);
});

test('DOM and GPU defer the last frame without dropping its ACK, raw transfers do not fill the DOM queue', (t) => {
  const frame = animation(t);
  let ack = 0;
  const conn = { view: 2, ack: () => ++ack };
  const dom = Object.assign(Object.create(DomTerminal.prototype), {
    conn, queue: [], raf: 0, fit() {}, onScreen() {}, renderHooks: [],
  });
  dom.push([{ t: 'screen' }, { t: 'raw' }, { t: 'welcome' }]);
  frame();
  assert.equal(dom.queue.length, 1);
  assert.equal(ack, 0);
  conn.view = 0;
  dom.setVisible(true);
  frame();
  assert.equal(ack, 1);
  conn.view = 2;
  conn.tc = { cols: () => 80 };
  const gpu = Object.assign(Object.create(GpuTerminal.prototype), {
    conn, raf: 0, frameDirty: true, gpu: { render() {}, pinned: () => true }, focused: false,
    onResize() {}, scheduleMirror() {}, placeTextarea() {}, fetchHistory() {}, renderHooks: [],
    pill: { classList: { toggle() {} } },
  });
  gpu.redraw();
  frame();
  assert.equal(ack, 1);
  conn.view = 0;
  gpu.setVisible(true);
  frame();
  assert.equal(ack, 2);
});

test('DOM resume: new scrollback before the first screen cannot hide a gap; fill only the latest window', async () => {
  const requests = [];
  const dom = Object.assign(Object.create(DomTerminal.prototype), {
    epoch: 1, maxSeq: 99, histCount: 100, filling: false,
    clearHist() { this.histCount = 0; this.maxSeq = -1; },
    addRowsKeepingView(rows) { this.histCount += rows.length; this.maxSeq = rows.at(-1).seq; },
    conn: {
      view: 0,
      async history(epoch, start, count) {
        requests.push([epoch, start, count]);
        return { epoch, rows: Array.from({ length: count }, (_, i) => ({ seq: start + i })) };
      },
    },
  });
  dom.onScrolled({ epoch: 1, rows: [{ seq: 550 }] });
  assert.equal(dom.maxSeq, 99);
  dom.syncHistory([1, 0, 551]);
  assert.deepEqual(requests, [[1, 251, 300]]);
  dom.syncHistory([1, 0, 552]);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(requests, [[1, 251, 300], [1, 551, 1]]);
  assert.equal(dom.maxSeq, 551);
});
