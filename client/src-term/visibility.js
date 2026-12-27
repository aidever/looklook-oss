// CSS 隐藏 iframe 不会改变子页的 visibilityState。页面是否在前台、当前是否在看这个终端是两个独立条件。
// 与 term-inject.js 一致：同源默认使用自己的来源；本机直连跨源时只认显式的 ll-parent。
const REQUEST = 'looklook:visibility-request';
const UPDATE = 'looklook:visibility';

function originOf(value, base) {
  try {
    const url = new URL(value, base);
    return /^https?:$/.test(url.protocol) ? url.origin : null;
  } catch {
    return null;
  }
}

/** 外层：每次切换或子页重新就绪都同步一次，只发给这个 iframe 的确定来源。 */
export function publishTermVisibility(frame, active) {
  const win = frame.ownerDocument.defaultView;
  const doc = frame.ownerDocument;
  const origin = originOf(frame.src, win.location.href);
  if (!origin) return undefined;
  const update = () => {
    const covered = doc.documentElement?.hasAttribute?.('data-next-covered');
    frame.contentWindow?.postMessage({ type: UPDATE, visible: active && !doc.hidden && !covered }, origin);
  };
  const onMessage = (event) => {
    if (event.source !== frame.contentWindow || event.origin !== origin) return;
    if (event.data?.type === REQUEST || event.data?.type === 'looklook:ready') update();
  };
  frame.addEventListener('load', update);
  doc.addEventListener('visibilitychange', update);
  doc.addEventListener('ll-cover', update);
  win.addEventListener('message', onMessage);
  win.addEventListener('pageshow', update);
  update();
  return () => {
    frame.removeEventListener('load', update);
    doc.removeEventListener('visibilitychange', update);
    doc.removeEventListener('ll-cover', update);
    win.removeEventListener('message', onMessage);
    win.removeEventListener('pageshow', update);
  };
}

/** 终端：单独打开、没法确认父窗口来源、旧管理台都正常可用；不接受第三方或不明确来源的指令。 */
export function watchTermVisibility(onChange, win = window) {
  const doc = win.document;
  const declared = new URLSearchParams(win.location.hash.slice(1)).get('ll-parent');
  const origin = declared ?? win.location.origin;
  const embedded = win.parent !== win && originOf(origin) === origin;
  let shown = true;
  const update = () => onChange(shown && !doc.hidden);
  const request = () => {
    update();
    if (embedded) win.parent.postMessage({ type: REQUEST }, origin);
  };
  const onMessage = (event) => {
    if (!embedded || event.source !== win.parent || event.origin !== origin) return;
    if (event.data?.type !== UPDATE || typeof event.data.visible !== 'boolean') return;
    shown = event.data.visible;
    update();
  };
  doc.addEventListener('visibilitychange', update);
  win.addEventListener('pageshow', request);
  if (embedded) win.addEventListener('message', onMessage);
  request();
  return () => {
    doc.removeEventListener('visibilitychange', update);
    win.removeEventListener('pageshow', request);
    win.removeEventListener('message', onMessage);
  };
}
