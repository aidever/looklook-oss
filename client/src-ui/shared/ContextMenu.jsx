// 用法：const ctx = useContextMenu(() => items); <div {...ctx.bind}> … </div> {ctx.menu}
import { touchUi } from './layers.js';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

export function selectedText(target) {
  const selection = window.getSelection();
  return selection?.rangeCount && !selection.isCollapsed && selection.getRangeAt(0).intersectsNode(target)
    ? selection.toString() : '';
}

export function menuPosition(e) {
  const rect = e.target.getBoundingClientRect();
  return {
    x: e.clientX || e.clientY ? e.clientX : rect.left,
    y: e.clientX || e.clientY ? e.clientY : rect.bottom,
    anchor: e.target,
    origin: rect,
    host: e.target.closest('dialog[open]') || document.body,
  };
}

// 老式 contextmenu 没有 pointerType。用同一目标的按下事件区分外接鼠标和长按。
const pointers = new WeakMap();
document.addEventListener('pointerdown', (e) => {
  pointers.set(e.target, { type: e.pointerType, time: e.timeStamp });
}, true);

export function canOpenContextMenu(e) {
  if (e.defaultPrevented || e.nativeEvent.isComposing) return false;
  if (e.type === 'contextmenu') {
    const down = pointers.get(e.target);
    const pointer = e.nativeEvent.pointerType || (down && e.timeStamp - down.time < 2000 && down.type);
    if (pointer === 'touch' || (!pointer && touchUi)) return false;
  }
  return !selectedText(e.target) && !e.target.isContentEditable && !e.target.closest('input, textarea, a[href]');
}

export function useContextMenu(getItems) {
  const [at, setAt] = useState(null);
  const get = useRef(getItems);
  get.current = getItems;
  const open = (e) => {
    if (!canOpenContextMenu(e)) return;
    const got = get.current(e);
    const items = Array.isArray(got) ? got.filter(Boolean) : [];
    if (!items.length) return;
    e.preventDefault();
    e.stopPropagation();
    setAt({ ...menuPosition(e), items, keyboard: e.type === 'keydown' });
  };
  const bind = {
    onContextMenu: open,
    onKeyDown: (e) => {
      if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) open(e);
    },
  };
  const menu = at && <ContextMenu {...at} onClose={() => setAt(null)} />;
  return { bind, menu };
}

export function ContextMenu({ x, y, host, anchor, origin, items, keyboard, onClose }) {
  const ref = useRef(null);
  const opener = useRef(document.activeElement);
  const [pos, setPos] = useState({ left: x, top: y, visibility: 'hidden' });
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    if (el.showPopover && !el.matches(':popover-open')) el.showPopover();
    const w = el.offsetWidth;
    const h = el.offsetHeight;
    setPos({ left: Math.max(8, Math.min(x, window.innerWidth - w - 8)), top: Math.max(8, Math.min(y, window.innerHeight - h - 8)) });
  }, [x, y]);
  useLayoutEffect(() => {
    if (keyboard && !pos.visibility) ref.current?.querySelector('button:enabled')?.focus({ preventScroll: true });
  }, [keyboard, pos.visibility]);
  useEffect(() => {
    const away = (e) => !ref.current?.contains(e.target) && onClose();
    // 滚动事件可能晚于右键到达。仅在目标实际移动时关闭，聊天自动滚动不应关掉侧栏菜单。
    const scroll = (e) => {
      if (e.target !== document && !e.target.contains?.(anchor)) return;
      const rect = anchor.getBoundingClientRect();
      if (rect.left !== origin.left || rect.top !== origin.top) onClose();
    };
    const key = (e) => {
      if (['Control', 'Meta', 'Alt', 'Shift'].includes(e.key)) return;
      if (e.isComposing || e.key === 'Tab') return onClose();
      // 菜单目标和底层选区可能不同，不能把删除、改名或剪贴板操作交给底层。
      if (!['Escape', 'ArrowDown', 'ArrowUp', 'Enter', ' '].includes(e.key)) {
        if (e.key === 'Delete' || e.key === 'Backspace' || e.key === 'F2' ||
            ((e.ctrlKey || e.metaKey) && ['a', 'x', 'c', 'v'].includes(e.key.toLowerCase()))) {
          e.preventDefault();
        }
        e.stopPropagation();
        return onClose();
      }
      e.preventDefault();
      e.stopPropagation();
      if (e.key === 'Escape') {
        if (ref.current.contains(document.activeElement)) opener.current?.focus({ preventScroll: true });
        return onClose();
      }
      const buttons = [...ref.current.querySelectorAll('button:enabled')];
      const index = buttons.indexOf(document.activeElement);
      if (e.key === 'Enter' || e.key === ' ') return buttons[index]?.click();
      if (!buttons.length) return;
      const next = e.key === 'ArrowDown' ? index + 1 : index < 1 ? buttons.length - 1 : index - 1;
      buttons[next % buttons.length]?.focus();
    };
    document.addEventListener('pointerdown', away, true);
    document.addEventListener('contextmenu', away, true);
    document.addEventListener('keydown', key, true);
    window.addEventListener('blur', onClose);
    window.addEventListener('resize', onClose);
    window.addEventListener('scroll', scroll, true);
    return () => {
      document.removeEventListener('pointerdown', away, true);
      document.removeEventListener('contextmenu', away, true);
      document.removeEventListener('keydown', key, true);
      window.removeEventListener('blur', onClose);
      window.removeEventListener('resize', onClose);
      window.removeEventListener('scroll', scroll, true);
    };
  }, [onClose, anchor, origin]);
  return createPortal(
    <ul
      ref={ref}
      popover="manual"
      className="menu-pop-list menu-pop-fixed context-menu"
      role="menu"
      style={pos}
      onMouseDown={(e) => e.preventDefault()}
      onClick={(e) => e.stopPropagation()}
      onContextMenu={(e) => { e.preventDefault(); e.stopPropagation(); }}
    >
      {items.map((it, i) =>
        it === 'sep' ? (
          <li key={`s${i}`} className="menu-pop-sep" role="separator" />
        ) : it.head ? (
          <li key={i} className="menu-pop-head" role="presentation">{it.head}</li>
        ) : it.label ? (
          <li key={`${i}:${it.label}`}>
            <button
              type="button"
              role="menuitem"
              className={it.danger ? 'danger' : ''}
              disabled={it.disabled}
              onClick={() => {
                onClose();
                it.onClick?.();
              }}
            >
              {it.icon && <it.icon size={17} aria-hidden="true" />}
              <span className="grow">{it.label}</span>
              {it.hint && <span className="menu-pop-hint">{it.hint}</span>}
            </button>
          </li>
        ) : null,
      )}
    </ul>,
    host,
  );
}
