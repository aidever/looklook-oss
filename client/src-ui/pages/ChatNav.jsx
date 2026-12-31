import { useCallback, useEffect, useRef, useState } from 'react';
import { ArrowUp, ChevronLeft, ChevronRight } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { computeSpineHeights, computeTurnMetrics, renderedTurns } from '../shared/chatNav.js';
import './ChatNav.css';

function scrollToUserEl(list, el, onJump) {
  if (!list || !el) return;
  onJump?.();
  const pad = window.innerWidth <= 640 ? 64 : 56;
  const top = el.getBoundingClientRect().top - list.getBoundingClientRect().top + list.scrollTop - pad;
  const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
  list.scrollTo({ top: Math.max(0, top), behavior: reduced ? 'auto' : 'smooth' });
  el.dataset.flash = '';
  setTimeout(() => delete el.dataset.flash, 1100);
}

/**
 * 对话画布内的轮次定位：
 * - 顶部液态玻璃胶囊（TurnPill）：当前提问滚出视口顶部时浮现，显示轮次与阅读深度进度，点击回开头、‹/› 或触屏左右轻滑切轮次。
 * - 正文旁空间时间脊柱（TurnSpine）：桌面宽屏上按各轮高度成比例呈现，游标跟随阅读深度，悬停预览、点击直达。
 */
export function ChatTurnNav({ items, list, inner, onJump }) {
  const { t } = useTranslation();
  const [users, setUsers] = useState([]);
  useEffect(() => {
    const nodes = inner.current?.querySelectorAll(':scope > .chat-user[data-key], :scope > .asst-projected-user > .chat-user[data-key]') ?? [];
    const next = renderedTurns(items, nodes);
    setUsers(prev => prev.length === next.length && prev.every((u, i) =>
      u.node === next[i].node && u.key === next[i].key && u.text === next[i].text) ? prev : next);
  }, [inner, items]);
  const spineRef = useRef(null);
  const [scrollable, setScrollable] = useState(false);
  const [nav, setNav] = useState({ activeIndex: -1, userAbove: false, progress: 0 });
  const [spineHeights, setSpineHeights] = useState([]);
  const pillRef = useRef(null);
  const swipeStart = useRef(null);

  const measure = useCallback(() => {
    const box = list.current;
    const host = inner.current;
    if (!box || !host || !users.length) {
      setNav((prev) => (prev.userAbove || prev.activeIndex !== -1 ? { activeIndex: -1, userAbove: false, progress: 0 } : prev));
      return;
    }
    const boxRect = box.getBoundingClientRect();
    // 底部舞台展开占满视口时自动隐藏顶部胶囊，避免压在仅剩的聊天缝隙上
    if (boxRect.height < 140) {
      setNav((prev) => (prev.userAbove ? { ...prev, userAbove: false } : prev));
      return;
    }
    setScrollable(users.length * 10 > boxRect.height - 112);
    const contentBottom = host.getBoundingClientRect().bottom;
    const rects = users.map(({ node }) => node.getBoundingClientRect());
    const turns = rects.map((r, i) => {
      const nextTop = rects[i + 1]?.top ?? contentBottom;
      return { top: r.top, bottom: Math.max(r.bottom, nextTop), userBottom: r.bottom };
    });
    const next = computeTurnMetrics(turns, boxRect.top, boxRect.height);
    setNav((prev) => (prev.activeIndex === next.activeIndex && prev.userAbove === next.userAbove && prev.progress === next.progress ? prev : next));
    if (users.length >= 2) {
      const hs = computeSpineHeights(turns.map((x) => x.bottom - x.top));
      setSpineHeights((prev) => (prev.length === hs.length && prev.every((v, i) => v === hs[i]) ? prev : hs));
    } else {
      setSpineHeights((prev) => (prev.length ? [] : prev));
    }
  }, [list, inner, users]);

  useEffect(() => {
    const box = list.current;
    if (!box) return undefined;
    let raf = 0;
    const schedule = () => {
      if (raf) return;
      raf = requestAnimationFrame(() => {
        raf = 0;
        measure();
      });
    };
    schedule();
    box.addEventListener('scroll', schedule, { passive: true });
    window.addEventListener('resize', schedule);
    let ro = null;
    if (typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(schedule);
      ro.observe(box);
      if (inner.current) ro.observe(inner.current);
    }
    return () => {
      if (raf) cancelAnimationFrame(raf);
      box.removeEventListener('scroll', schedule);
      window.removeEventListener('resize', schedule);
      ro?.disconnect();
    };
  }, [list, inner, measure, items.length]);

  // 胶囊隐藏时若焦点仍在内部，安全归还到滚动区
  useEffect(() => {
    if (!nav.userAbove && pillRef.current?.contains(document.activeElement)) {
      list.current?.focus({ preventScroll: true });
    }
  }, [nav.userAbove, list]);

  useEffect(() => {
    const spine = spineRef.current;
    if (!scrollable || !spine) return;
    const segment = spine.children[nav.activeIndex];
    if (!segment) return;
    if (segment.offsetTop < spine.scrollTop) spine.scrollTop = segment.offsetTop;
    else if (segment.offsetTop + segment.offsetHeight > spine.scrollTop + spine.clientHeight) {
      spine.scrollTop = segment.offsetTop + segment.offsetHeight - spine.clientHeight;
    }
  }, [scrollable, nav.activeIndex]);

  const jumpTo = (index) => scrollToUserEl(list.current, users[index]?.node, onJump);

  if (!users.length) return null;
  const activeIdx = Math.max(0, Math.min(users.length - 1, nav.activeIndex));
  const cur = users[activeIdx];
  const curLabel = cur?.text?.trim() || t('chat.turn_image');
  const showPill = nav.userAbove && Boolean(cur);

  const onTouchStart = (e) => {
    swipeStart.current = e.touches[0]?.clientX ?? null;
  };
  const onTouchEnd = (e) => {
    if (swipeStart.current == null) return;
    const dx = (e.changedTouches[0]?.clientX ?? swipeStart.current) - swipeStart.current;
    swipeStart.current = null;
    if (Math.abs(dx) < 36) return;
    if (dx > 0 && activeIdx > 0) jumpTo(activeIdx - 1);
    else if (dx < 0 && activeIdx < users.length - 1) jumpTo(activeIdx + 1);
  };

  return (
    <>
      <div
        ref={pillRef}
        className="chat-turn-pill-wrap"
        data-show={showPill ? '' : undefined}
        aria-hidden={!showPill}
        onTouchStart={onTouchStart}
        onTouchEnd={onTouchEnd}
      >
        <div className="chat-turn-pill">
          <button
            type="button"
            className="chat-turn-pill-main"
            tabIndex={showPill ? 0 : -1}
            onClick={() => jumpTo(activeIdx)}
            title={t('chat.turn_jump_start')}
          >
            <span className="chat-turn-pill-idx">{activeIdx + 1}/{users.length}</span>
            <span className="chat-turn-pill-text">{curLabel}</span>
            <span className="chat-turn-pill-cta">
              <ArrowUp size={12} aria-hidden="true" />
              {t('chat.turn_start')}
            </span>
          </button>
          {users.length > 1 && (
            <div className="chat-turn-pill-nav">
              <button
                type="button"
                tabIndex={showPill ? 0 : -1}
                disabled={activeIdx <= 0}
                onClick={() => jumpTo(activeIdx - 1)}
                aria-label={t('chat.turn_prev')}
                title={t('chat.turn_prev')}
              >
                <ChevronLeft size={14} aria-hidden="true" />
              </button>
              <button
                type="button"
                tabIndex={showPill ? 0 : -1}
                disabled={activeIdx >= users.length - 1}
                onClick={() => jumpTo(activeIdx + 1)}
                aria-label={t('chat.turn_next')}
                title={t('chat.turn_next')}
              >
                <ChevronRight size={14} aria-hidden="true" />
              </button>
            </div>
          )}
          <span className="chat-turn-pill-bar" aria-hidden="true">
            <span style={{ width: `${nav.progress}%` }} />
          </span>
        </div>
      </div>

      {spineHeights.length >= 2 && (
        <nav ref={spineRef} className="chat-turn-spine" data-scroll={scrollable || undefined} aria-label={t('chat.turn_spine')}>
          {users.slice(0, spineHeights.length).map((u, i) => {
            const label = u.text?.trim() || t('chat.turn_image');
            const active = i === activeIdx;
            return (
              <button
                key={u.key ?? i}
                type="button"
                className="chat-spine-seg"
                title={scrollable ? label : undefined}
                data-active={active ? '' : undefined}
                style={{ height: `${spineHeights[i]}px`, '--spine-cur': active ? `${Math.min(78, nav.progress)}%` : '0%' }}
                onClick={() => jumpTo(i)}
                aria-label={`${i + 1}/${users.length}: ${label}`}
              >
                <span className="chat-spine-track" aria-hidden="true">
                  <span className="chat-spine-cursor" />
                </span>
                <span className="chat-spine-tip" aria-hidden="true">
                  <b>#{i + 1}</b> {label}
                </span>
              </button>
            );
          })}
        </nav>
      )}
    </>
  );
}
