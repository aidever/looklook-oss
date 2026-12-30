// 用法：const ctx = useContextMenu(() => items); <div {...ctx.bind}> … </div> {ctx.menu}
import { isDesktopApp } from './layers.js';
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

export function useContextMenu(getItems) {
  const [at, setAt] = useState(null);
  const get = useRef(getItems);
  get.current = getItems;
  const bind = {
    onContextMenu: (e) => {
      if (!isDesktopApp || e.defaultPrevented || e.nativeEvent?.pointerType === 'touch') return;
      // 交给全局编辑菜单。别处尚未清除的选区不应挡住会话操作。
      if (selectedText(e.target) || e.target.isContentEditable || e.target.closest('input, textarea, a[href]')) return;
      const got = get.current(e);
      const items = Array.isArray(got) ? got.filter(Boolean) : [];
      if (!items.length) return;
      e.preventDefault();
      e.stopPropagation();
      setAt({ ...menuPosition(e), items });
    },
  };
  const menu = at && <ContextMenu {...at} onClose={() => setAt(null)} />;
  return { bind, menu };
}

export function ContextMenu({ x, y, host, anchor, origin, items, onClose }) {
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
  useEffect(() => {
    const away = (e) => !ref.current?.contains(e.target) && onClose();
    // 滚动事件可能晚于右键到达。仅在目标实际移动时关闭，聊天自动滚动不应关掉侧栏菜单。
    const scroll = (e) => {
      if (e.target !== document && !e.target.contains?.(anchor)) return;
      const rect = anchor.getBoundingClientRect();
      if (rect.left !== origin.left || rect.top !== origin.top) onClose();
    };
    const key = (e) => {
      if (!['Escape', 'ArrowDown', 'ArrowUp', 'Enter'].includes(e.key) || e.isComposing) return onClose();
      e.preventDefault();
      e.stopPropagation();
      if (e.key === 'Escape') {
        if (ref.current.contains(document.activeElement)) opener.current?.focus({ preventScroll: true });
        return onClose();
      }
      const buttons = [...ref.current.querySelectorAll('button:enabled')];
      const index = buttons.indexOf(document.activeElement);
      if (e.key === 'Enter') return buttons[index]?.click();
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
