// The only incoming operations registered here are local UI intents. There is
// deliberately no message for "fetch", "send", "approve", "eval" or "execute".
export const WORKSPACE = '/static/next/w';
const protocol = 'looklook.next/1';
export function createChannel(win) {
  const id = Array.from(win.crypto.getRandomValues(new Uint32Array(4))).join('-');
  const handlers = new Map();
  const snapshots = new Map();
  let ready = false;
  let challenge = '';
  let native;
  try {
    // With the RTC boot page the WebView object belongs to the top window.
    if (win.top.location.origin === win.location.origin) native = win.top.nsh;
  } catch { /* no access across origins */ }
  const environment = new Promise(resolve => {
    if (!native?.postMessage) return resolve({ os:'web' });
    const timer = win.setTimeout(() => resolve({ os:'web' }), 3500);
    handlers.set('features', value => {
      if (!value || !['linux','macos','windows','android','ios'].includes(value.os)) return;
      win.clearTimeout(timer);
      handlers.delete('features');
      resolve({ os:value.os, desktop:value.desktop===true, exportFile:value.exportFile===true });
    });
  });

  const post = (kind, payload) => {
    const data = JSON.stringify({ protocol, id, kind, payload, challenge });
    if (native?.postMessage) native.postMessage(data);
    else if (win !== win.parent) win.parent.postMessage(data, win.location.origin);
  };
  const receive = e => {
    if (native?.postMessage) {
      if (e.source !== null && e.source !== win.top) return;
      if (e.origin && e.origin !== win.location.origin) return;
    } else if (win === win.parent || e.source !== win.parent || e.origin !== win.location.origin) return;
    if (typeof e.data !== 'string' || e.data.length > 2800000) return;
    let value;
    try { value = JSON.parse(e.data); } catch { return; }
    if (value?.protocol !== protocol || value.id !== id) return;
    if (value.kind === 'connect') {
      if (typeof value.payload !== 'string' || !value.payload || value.payload.length>80) return;
      challenge = value.payload;
      ready = true;
      post('connected', null);
      win.document.documentElement.classList.add('next-connected');
      for (const [kind, data] of snapshots) post(kind, data);
      return;
    }
    if (ready && value.challenge===challenge) handlers.get(value.kind)?.(value.payload);
  };
  const target = native?.postMessage ? win.top : win;
  target.addEventListener('message', receive);
  const hello = () => post('hello', null);
  hello();
  const handshake = win.setInterval(() => {
    if (ready) win.clearInterval(handshake);
    else hello();
  }, 1100);
  win.addEventListener('pagehide', e => {
    if (!e.persisted) {
      win.clearInterval(handshake);
      target.removeEventListener('message', receive);
    }
  });
  win.addEventListener('pageshow', e => { if (e.persisted) hello(); });

  return {
    native: Boolean(native?.postMessage),
    environment,
    // Imperative requests are never cached or replayed on reconnection.
    send(kind, payload) {
      if (!ready) throw Error('disconnected');
      post(kind, payload);
    },
    publish(kind, payload) {
      snapshots.set(kind, payload);
      if (ready) post(kind, payload);
    },
    listen(kind, fn) {
      handlers.set(kind, fn);
      return () => { if (handlers.get(kind) === fn) handlers.delete(kind); };
    },
  };
}
export const channel = typeof window !== 'undefined' ? createChannel(window) : null;
