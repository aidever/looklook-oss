// 缓存的会话还会收到新消息。display:none 下两种高度都是 0，不等于真的还有空白。
export function visibleChatList(el, active) {
  return Boolean(active && el && !el.ownerDocument.hidden && el.clientHeight > 0 && el.clientWidth > 0 &&
    el.checkVisibility?.({ visibilityProperty: true }) !== false);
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
