// 缓存的会话还会收到新消息。display:none 下两种高度都是 0，不等于真的还有空白。
export function visibleChatList(el, active) {
  return Boolean(active && el && !el.ownerDocument.hidden && el.clientHeight > 0 && el.clientWidth > 0 &&
    el.checkVisibility?.({ visibilityProperty: true }) !== false);
}

// Track a visible node, not the total height. When messages arrive below
// the viewport during a history read, they should not move the reader.
export function captureReadingPosition(list, inner) {
  if(!list || !inner)return null;
  const box=list.getBoundingClientRect();
  const item=Array.from(inner.children).find(node=>{
    if(node.hidden || node.classList.contains('chat-older'))return false;
    const r=node.getBoundingClientRect();
    return r.bottom>box.top && r.top<box.bottom && r.height>0;
  });
  if(!item)return null;
  const top=item.getBoundingClientRect().top-box.top;
  let stopped=false;
  const cancel=()=>{
    stopped=true;
    for(const type of events)list.removeEventListener(type,cancel);
  };
  const events=['wheel','touchstart','keydown','pointerdown'];
  for(const type of events)list.addEventListener(type,cancel,{passive:true});
  function restore(){
    if(stopped || !list.isConnected || !inner.contains(item))return;
    const delta=item.getBoundingClientRect().top-list.getBoundingClientRect().top-top;
    if(Math.abs(delta)>=1)list.scrollTop+=delta;
  }
  return {restore,cancel};
}

/** 只为当前普通对话补满首屏。首帧尺寸可能仍为 0；等布局完成或网页回到前台再判断。 */
export function watchChatFill(el, loadOlder) {
  const doc = el.ownerDocument;
  let raf = 0;
  const check = () => {
    raf = 0;
    if (visibleChatList(el, true) && el.scrollHeight - el.clientHeight < 40) loadOlder();
  };
  const schedule = () => {
    if (!raf && !doc.hidden) raf = requestAnimationFrame(check);
  };
  const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(schedule);
  if (observer) observer.observe(el);
  else schedule();
  doc.addEventListener('visibilitychange', schedule);
  return () => {
    observer?.disconnect();
    doc.removeEventListener('visibilitychange', schedule);
    cancelAnimationFrame(raf);
  };
}
