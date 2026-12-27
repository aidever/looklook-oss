import { classicPath as classic, protocol, validDevice } from './model.ts';
// The workspace can only be our own entry.
// Never point this privileged frame at a user-supplied URL or an HTML preview.
const prefix = '/static/next/';

// NSH activates controls on pointerup. On WebKit, removing that control
// before touchend can send the same tap as a mouse click to a newly
// exposed workspace button. The detached touch target still gets touchend
// even when the document does not. Cancel only that compatibility action.
export function watchShellTouch(start) {
  if (start.touches.length!==1 || start.changedTouches.length!==1) return;
  const {target,identifier}=start.changedTouches[0];
  const finish=event=>{
    const touch=Array.from(event.changedTouches).find(t=>t.identifier===identifier);
    if (!touch) return;
    target.removeEventListener('touchend',finish,{capture:true});
    target.removeEventListener('touchcancel',finish,{capture:true});
    if (event.type!=='touchend' || !event.cancelable || event.defaultPrevented || event.touches.length) return;
    if (!target.isConnected || target.ownerDocument.elementFromPoint(touch.clientX,touch.clientY)?.tagName==='IFRAME')
      event.preventDefault();
  };
  target.addEventListener('touchend',finish,{capture:true,passive:false});
  target.addEventListener('touchcancel',finish,{capture:true,passive:true});
}

// The keyboard can shrink or pan only the top-level visual viewport. A
// nested workspace still measures its entire iframe. Let NSH's existing
// ResizeObserver resize that iframe, keeping the same document and focus.
function fitViewport() {
  const root = document.documentElement;
  if (window !== window.top) {
    // RTC already fits its own frame and passes through safe-area insets.
    root.classList.add('next-embedded');
    return;
  }
  const vv = window.visualViewport;
  if (!vv) return;
  let frame, settle;
  const measure = () => {
    frame = undefined;
    const {height,offsetTop,scale} = vv;
    const layout = root.clientHeight;
    const available = Math.floor(height);
    // Never counteract pinch zoom or count a layout resize twice.
    if (!(scale >= .99 && scale <= 1.01 && available > 0 && available < layout-1 && Number.isFinite(offsetTop))) {
      root.classList.remove('next-clipped');
      root.style.removeProperty('--next-top');
      root.style.removeProperty('--next-height');
      return;
    }
    const top = Math.max(0,Math.min(layout-available,Math.round(offsetTop)));
    root.style.setProperty('--next-top',top+'px');
    root.style.setProperty('--next-height',available+'px');
    root.classList.add('next-clipped');
  };
  const queue = () => {
    if (frame === undefined) frame = requestAnimationFrame(measure);
  };
  const resume = () => {
    if (document.hidden) return;
    // A returning tab can miss the keyboard closing, or still report the
    // old size for the first frame of a rotation or page restoration.
    queue();
    clearTimeout(settle);
    settle = setTimeout(queue,300);
  };
  measure();
  vv.addEventListener('resize',queue);
  vv.addEventListener('scroll',queue);
  window.addEventListener('resize',queue);
  window.addEventListener('pageshow',resume);
  window.addEventListener('orientationchange',resume);
  document.addEventListener('visibilitychange',resume);
}

// Tauri receives native drops in the outer window. Keep paths within the
// active, same-origin workspace. A separate preview or a covered workspace
// must never receive dropped paths.
export function workspaceDrag(win, frame, detail) {
  if (!win.__LOOKLOOK_DESKTOP__ || win.top !== win || !frame.isConnected) return;
  try {
    const target = frame.contentWindow;
    if (!target || target.location.origin !== win.location.origin ||
        !target.location.pathname.startsWith(prefix + 'w/')) return;
    const scale = detail?.physical ? win.devicePixelRatio : 1;
    const x = detail?.x / scale;
    const y = detail?.y / scale;
    const inside = !frame.inert && Number.isFinite(x) && Number.isFinite(y) &&
      win.document.elementFromPoint(x, y) === frame;
    const rect = frame.getBoundingClientRect();
    target.dispatchEvent(new target.CustomEvent('ll-file-drag', {
      detail: inside ? { x: x - rect.left, y: y - rect.top, paths: detail.paths } : {},
    }));
  } catch { /* Navigating away or cross-origin content. */ }
}

export function createHost(player) {
  // The headless NSH runner also instantiates a host for pure component tests.
  if (typeof document==='undefined' || typeof location==='undefined') return {call(){throw new Error('Browser unavailable')}};
  fitViewport();
  document.getElementById('app').addEventListener('touchstart',watchShellTouch,{capture:true,passive:true});
  const initial=new URL(location.href);
  const devices=initial.searchParams.getAll('d');
  const entry=devices.length===1 && validDevice(devices[0]) ? devices[0] : '';
  let route = classic(initial.searchParams.get('at'));
  const rescue = document.getElementById('classic-link');
  const exit = document.getElementById('classic-exit');
  const dismiss = document.getElementById('classic-close');
  const notice = document.getElementById('classic-status');
  let timer;
  function clearPrompt() {
    clearTimeout(timer);
    rescue.classList.remove('prompt');
    exit.classList.remove('prompt');
    dismiss.hidden = true;
    notice.textContent = '';
  }
  dismiss.addEventListener('click',clearPrompt);
  document.addEventListener('visibilitychange',clearPrompt);
  window.addEventListener('pagehide',clearPrompt);
  window.addEventListener('blur',()=>{
    // Focusing the embedded workspace can blur its parent. Wait until
    // focus settles before deciding that the whole window was left.
    setTimeout(()=>{if(!document.hasFocus())clearPrompt()},0);
  });
  document.addEventListener('pointerdown',event=>{
    if(!exit.contains(event.target))clearPrompt();
  },true);
  exit.addEventListener('keydown',event=>{
    if(event.key==='Escape'){
      clearPrompt();
      if(document.activeElement===rescue)rescue.blur();
    }
  });
  const original = new URL(rescue.getAttribute('href'), location.origin).origin;
  const destination = () => original + route;
  const update = (path,address=path) => {
    route = classic(path);
    rescue.href = destination();
    const url = new URL(prefix, location.origin);
    // The handoff may carry a resolved starting directory. Keep the actual
    // Next URL free of implied paths so reload honours updated preferences.
    const here=classic(address);
    if (entry) url.searchParams.set('d',entry);
    if (here !== '/') url.searchParams.set('at', here);
    if (location.href !== url.href) history.replaceState(history.state, '', url.href);
  };
  update(route);
  player.registerComponent('looklook.workspace', ctx => {
    const element = document.createElement('iframe');
    element.title = 'Looklook · 工作区';
    element.style.border = 'none';
    element.allow = 'clipboard-read; clipboard-write; autoplay; fullscreen';
    element.referrerPolicy = 'no-referrer';
    // Some browsers leave this tab visible when Classic opens. A press in
    // the workspace means the user has resumed here. It does not bubble out
    // of this iframe, and a change in focus alone may be programmatic.
    const listen = () => {
      try {
        const win = element.contentWindow;
        if (win?.location.origin === location.origin) win.addEventListener('pointerdown',clearPrompt,true);
      } catch {}
    };
    element.addEventListener('load',listen);
    const drag = event => workspaceDrag(window, element, event.detail);
    if (window.__LOOKLOOK_DESKTOP__) window.addEventListener('ll-file-drag', drag);
    const receive = e => {
      if (e.source !== element.contentWindow || e.origin !== location.origin || typeof e.data !== 'string') return;
      let v;
      try { v = JSON.parse(e.data); } catch { return; }
      if (v?.protocol !== protocol) return;
      if (v.kind === 'catalog' && v.payload && Array.isArray(v.payload.rows)) {
        update(v.payload.classic,v.payload.address);
        const title = v.payload.rows.find(r => r.current)?.title;
        document.title = title ? title + ' · Looklook Next' : 'Looklook Next';
      }
      if (v.kind === 'location') update(v.payload);
      ctx.emit('packet', { data: e.data });
    };
    window.addEventListener('message', receive);
    const start=new URL(prefix+'w'+route,location.origin);
    if (entry && !start.searchParams.has('d')) start.searchParams.set('d',entry);
    element.src = start.href;
    return {
      element,
      setProp() {},
      command(name, data) {
        if (name === 'modal') element.inert = data === 'on';
        if (name === 'post' && typeof data === 'string') element.contentWindow?.postMessage(data, location.origin);
      },
      destroy() {
        element.removeEventListener('load',listen);
        window.removeEventListener('ll-file-drag', drag);
        try { element.contentWindow?.removeEventListener('pointerdown',clearPrompt,true); } catch {}
        window.removeEventListener('message', receive);
      },
    };
  });
  return {
    call(name) {
      if (name === 'ready') {
        document.documentElement.classList.add('next-ready');
        return true;
      }
      if (name === 'classic') {
        // about:blank with an opener would first clone the original tab's
        // terminal ID in sessionStorage. Disown the opener at creation time.
        clearPrompt();
        // A null result is also normal for noopener. A slow foreground tab
        // may take longer than this timer. Never pull focus away from a
        // terminal, text input or IME just to offer the alternate link.
        timer=setTimeout(()=>{
          if(document.hidden)return;
          rescue.classList.add('prompt');
          exit.classList.add('prompt');
          dismiss.hidden=false;
          notice.textContent=navigator.language.startsWith('zh')
            ? '如果经典版没有打开，可使用“打开经典版”链接。'
            : 'If Classic did not open, use the Open Classic link.';
        },450);
        // Some hosts throw instead of returning null. The same link works
        // in either case. The action must not attempt a second navigation.
        try { window.open(destination(),'_blank','noopener,noreferrer'); } catch {}
        return true;
      }
      throw new Error('Unsupported host action');
    },
  };
}
