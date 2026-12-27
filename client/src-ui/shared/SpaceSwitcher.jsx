// 左上角云端空间切换胶囊（docs/CLOUD_TEAM_ARCHITECTURE_DESIGN.md）：
// - 渐进折叠：未登录或只有 1 个 1 人 1 队空间时完全不渲染（纯个人 0 噪音）；
// - 多团队/多组织时渲染极简单胶囊 [组织 · 团队 ▾]，按组织分组，每组织首行固定「我的待办（全公司）」；
// - 严格遵循 Modern Web Guidance menu/popover 规范：commandfor/command + popover="auto" + focusgroup="menu nomemory"
//   以及不支持 focusgroup / invokers / CSS Anchor Positioning 浏览器时的渐进回退。
import { Building2, ChevronDown, Inbox, LayoutGrid } from 'lucide-react';
import { Fragment, useCallback, useEffect, useId, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useRouter } from './router.jsx';
import { consoleHost, consolePath } from './consoleHost.js';
import { useSpace } from './spaceApi.js';

const supportsFocusGroup = () => typeof HTMLElement !== 'undefined' && 'focusGroup' in HTMLElement.prototype;
const supportsInvokers = () => typeof HTMLButtonElement !== 'undefined' && 'commandForElement' in HTMLButtonElement.prototype;
const supportsAnchorPos = () => typeof CSS !== 'undefined' && typeof CSS.supports === 'function' && CSS.supports('position-area: block-end');
const supportsPopover = () => typeof HTMLElement !== 'undefined' && Object.hasOwn(HTMLElement.prototype, 'popover');

function menuItemsOf(group) {
  if (!group) return [];
  return [...group.querySelectorAll('button')].filter(
    (item) => item.closest('[focusgroup]') === group && !item.disabled && item.getAttribute('aria-disabled') !== 'true',
  );
}

function selectionKey(row) {
  const id = row.public_id || row.id;
  return String(consoleHost.base ? id || row.slug : row.slug || id);
}

export default function SpaceSwitcher({ compact = false, label }) {
  const { t } = useTranslation();
  const { navigate, search } = useRouter();
  const space = useSpace();
  const uid = useId().replace(/[^a-zA-Z0-9_-]/g, '');
  const triggerId = `space-trigger-${uid}`;
  const menuId = `space-menu-${uid}`;

  const triggerRef = useRef(null);
  const popoverRef = useRef(null);
  const groupRef = useRef(null);
  const enterOnOpenRef = useRef(false);
  const pointerDownRef = useRef(false);
  const [open, setOpen] = useState(false);

  const hideMenu = useCallback((restoreFocus = false) => {
    const pop = popoverRef.current;
    if (pop && supportsPopover() && pop.matches(':popover-open')) {
      pop.hidePopover();
    } else if (pop) {
      pop.classList.remove(':popover-open');
      setOpen(false);
    }
    if (restoreFocus) triggerRef.current?.focus({ preventScroll: true });
  }, []);

  const positionFallback = useCallback(() => {
    const pop = popoverRef.current;
    const trg = triggerRef.current;
    if (!pop || !trg || supportsAnchorPos()) return;
    const r = trg.getBoundingClientRect();
    const mw = pop.offsetWidth || Math.min(280, window.innerWidth - 16);
    const left = Math.max(8, Math.min(r.left, window.innerWidth - mw - 8));
    const top = Math.min(r.bottom + 6, window.innerHeight - pop.offsetHeight - 8);
    pop.style.left = `${left}px`;
    pop.style.top = `${Math.max(8, top)}px`;
  }, []);

  // 监听原生 popover toggle，同步 aria-expanded、定位回退与焦点进入
  useEffect(() => {
    const pop = popoverRef.current;
    if (!pop) return undefined;
    const onToggle = (ev) => {
      const nextOpen = ev.newState === 'open';
      setOpen(nextOpen);
      if (nextOpen) {
        positionFallback();
        if (enterOnOpenRef.current) {
          enterOnOpenRef.current = false;
          const first = menuItemsOf(groupRef.current)[0];
          first?.focus({ preventScroll: true });
        } else {
          triggerRef.current?.focus({ preventScroll: true });
        }
      } else {
        enterOnOpenRef.current = false;
      }
    };
    pop.addEventListener('toggle', onToggle);
    return () => pop.removeEventListener('toggle', onToggle);
  }, [positionFallback, space.showSwitcher]);

  // 不支持原生 focusgroup 的浏览器回退：补 role="menu"/role="menuitem" 与方向键漫游
  useEffect(() => {
    const group = groupRef.current;
    if (!group || supportsFocusGroup()) return undefined;
    group.setAttribute('role', 'menu');
    group.querySelectorAll('button:not([role])').forEach((item) => item.setAttribute('role', 'menuitem'));
    const onKey = (ev) => {
      if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(ev.key)) return;
      const items = menuItemsOf(group);
      const cur = items.indexOf(document.activeElement);
      if (cur < 0 || !items.length) return;
      const next =
        ev.key === 'Home'
          ? 0
          : ev.key === 'End'
            ? items.length - 1
            : (cur + (ev.key === 'ArrowUp' ? -1 : 1) + items.length) % items.length;
      ev.preventDefault();
      ev.stopImmediatePropagation();
      items[next]?.focus({ preventScroll: true });
    };
    group.addEventListener('keydown', onKey, true);
    return () => group.removeEventListener('keydown', onKey, true);
  }, [space.orgs]);

  // 焦点离开菜单系统时关闭菜单（符合 MWG menu 规范）
  useEffect(() => {
    if (!open) return undefined;
    const onFocusIn = (ev) => {
      if (!popoverRef.current?.contains(ev.target) && !triggerRef.current?.contains(ev.target)) {
        hideMenu(false);
      }
    };
    const onDocDown = (ev) => {
      if (!supportsPopover() && !popoverRef.current?.contains(ev.target) && !triggerRef.current?.contains(ev.target)) {
        hideMenu(false);
      }
    };
    document.addEventListener('focusin', onFocusIn);
    document.addEventListener('pointerdown', onDocDown);
    return () => {
      document.removeEventListener('focusin', onFocusIn);
      document.removeEventListener('pointerdown', onDocDown);
    };
  }, [open, hideMenu]);

  // 渐进折叠：未登录或纯个人单人单队空间，完全不渲染
  if (!space.showSwitcher || !space.currentOrg) return null;

  const orgName = space.currentOrg.name || space.currentOrg.slug;
  const teamLabel = space.mode === 'todos' ? t('space.my_todos_short') : space.currentTeam?.name || space.currentTeam?.slug || '';
  const pillText = label || (compact ? teamLabel || orgName : `${orgName}${teamLabel ? ` · ${teamLabel}` : ''}`);

  const toggleFallback = () => {
    const pop = popoverRef.current;
    if (!pop) return;
    if (supportsPopover()) {
      if (pop.matches(':popover-open')) pop.hidePopover();
      else pop.showPopover({ source: triggerRef.current });
    } else {
      const next = !open;
      setOpen(next);
      if (next) {
        pop.classList.add(':popover-open');
        positionFallback();
        if (enterOnOpenRef.current) {
          enterOnOpenRef.current = false;
          requestAnimationFrame(() => menuItemsOf(groupRef.current)[0]?.focus({ preventScroll: true }));
        }
      } else {
        pop.classList.remove(':popover-open');
      }
    }
  };

  const onTriggerPointerDown = () => {
    pointerDownRef.current = true;
  };

  const onTriggerClick = () => {
    const fromPointer = pointerDownRef.current;
    pointerDownRef.current = false;
    if (!fromPointer && !open) enterOnOpenRef.current = true;
    if (!supportsInvokers()) toggleFallback();
  };

  const onTriggerKeyDown = (ev) => {
    if (ev.key === 'ArrowDown') {
      ev.preventDefault();
      if (open) {
        menuItemsOf(groupRef.current)[0]?.focus({ preventScroll: true });
      } else {
        enterOnOpenRef.current = true;
        triggerRef.current?.click();
      }
    } else if (ev.key === 'Escape' && open) {
      ev.preventDefault();
      hideMenu(true);
    }
  };

  const onMenuKeyDown = (ev) => {
    if (ev.key === 'Escape') {
      ev.preventDefault();
      ev.stopPropagation();
      hideMenu(true);
    } else if (ev.key === 'Tab') {
      hideMenu(false);
    }
  };

  const onItemHover = (ev) => {
    const btn = ev.currentTarget;
    if (document.elementFromPoint(ev.clientX, ev.clientY)?.closest('button') !== btn) return;
    if (document.activeElement !== btn) btn.focus({ preventScroll: true });
  };

  const pickTodos = (org) => {
    space.selectTodos(selectionKey(org));
    hideMenu(false);
    navigate('/space?tab=tasks&scope=todos');
  };

  const pickTeam = (org, team) => {
    space.selectTeam(selectionKey(org), selectionKey(team));
    hideMenu(false);
    if (consolePath(location.pathname).startsWith('/space')) {
      const keepArchive = consoleHost.base && new URLSearchParams(search).get('tab') === 'artifacts';
      navigate(keepArchive ? '/space?tab=artifacts' : '/space');
    }
  };

  const openSpaceHome = () => {
    hideMenu(false);
    navigate('/space');
  };

  return (
    <div className={`space-switch ${compact ? 'space-switch-compact' : ''}`} style={{ '--space-anchor': '--' + triggerId }}>
      <button
        ref={triggerRef}
        id={triggerId}
        type="button"
        className="space-pill"
        aria-haspopup="menu"
        aria-expanded={open}
        commandfor={menuId}
        command="toggle-popover"
        onPointerDown={onTriggerPointerDown}
        onClick={onTriggerClick}
        onKeyDown={onTriggerKeyDown}
        title={`${orgName}${teamLabel ? ` · ${teamLabel}` : ''}`}
      >
        <Building2 size={14} className="space-pill-ico" aria-hidden="true" />
        <span className="ellipsis">{pillText}</span>
        <ChevronDown size={13} className="space-pill-chev" aria-hidden="true" />
      </button>
      <div ref={popoverRef} id={menuId} popover="auto" className="space-menu-pop" onKeyDown={onMenuKeyDown}>
        <div ref={groupRef} focusgroup="menu nomemory" aria-labelledby={triggerId} className="space-menu">
          {space.orgs.map((org, idx) => {
            const oid = org.slug || org.public_id || String(org.id);
            const isCurOrg = !space.unavailable && space.currentOrg === org;
            const teams = Array.isArray(org.teams) ? org.teams : [];
            return (
              <Fragment key={oid}>
                {idx > 0 && <hr aria-hidden="true" />}
                <div className="space-menu-org" aria-hidden="true">
                  <span className="ellipsis">{org.name || org.slug}</span>
                  {org.status === 'read_only' && <span className="badge">{t('space.read_only_short')}</span>}
                </div>
                <div role="group" aria-label={org.name || org.slug}>
                  <button
                    type="button"
                    role="menuitemradio"
                    aria-checked={isCurOrg && space.mode === 'todos'}
                    className="space-menu-item space-menu-todos"
                    onPointerMove={onItemHover}
                    onClick={() => pickTodos(org)}
                  >
                    <Inbox size={14} aria-hidden="true" />
                    <span className="ellipsis">{t('space.my_todos_org')}</span>
                  </button>
                  {teams.map((tm) => {
                    const tid = tm.slug || tm.public_id || String(tm.id);
                    const selected = isCurOrg && space.mode === 'team' && space.currentTeam === tm;
                    return (
                      <button
                        key={tid}
                        type="button"
                        role="menuitemradio"
                        aria-checked={selected}
                        className="space-menu-item"
                        onPointerMove={onItemHover}
                        onClick={() => pickTeam(org, tm)}
                      >
                        <span className="ellipsis">{tm.name || tm.slug}</span>
                        {tm.visibility === 'closed' && <span className="hint" aria-hidden="true">{t('space.closed_short')}</span>}
                      </button>
                    );
                  })}
                </div>
              </Fragment>
            );
          })}
          <hr aria-hidden="true" />
          <button type="button" className="space-menu-item space-menu-open" onPointerMove={onItemHover} onClick={openSpaceHome}>
            <LayoutGrid size={14} aria-hidden="true" />
            <span className="ellipsis">{t('space.open_workspace')}</span>
          </button>
        </div>
      </div>
    </div>
  );
}
