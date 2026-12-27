import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { buildSwarmCursors, detectSwarmItTrigger, measureTextareaSpan } from './swarmEasterEgg.js';

const BURST_TTL_MS = 740;

function prefersReducedMotion() {
  return typeof window !== 'undefined' && window.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches;
}

function CursorIcon() {
  return (
    <svg className="swarm-egg-svg" viewBox="-5 -5 24 26" width="22" height="24" aria-hidden="true">
      {/* 点击瞬间在指尖炸开的 3 条微型射线 */}
      <g className="swarm-egg-spark">
        <line x1="-1" y1="-1" x2="-4" y2="-4" />
        <line x1="1" y1="-2" x2="2" y2="-5" />
        <line x1="-2" y1="1" x2="-5" y2="2" />
      </g>
      {/* 经典黑底白边箭头指针，指尖精确落在 (0, 0) */}
      <path
        className="swarm-egg-arrow"
        d="M0 0 L0 14.5 L3.6 11.4 L6.4 17.4 L8.8 16.2 L6.1 10.3 L10.8 10.3 Z"
      />
    </svg>
  );
}

/**
 * AI 对话会话（Claude Code / Codex / Antigravity）输入 "swarm it" 时的多指针围攻彩蛋（复刻 Codex 桌面端彩蛋）。
 * 仅在 enabled === true 时生效，零侵入且动画结束后自动卸载。
 */
export default function SwarmEasterEgg({ enabled, textareaRef, text }) {
  const prevText = useRef(text ?? '');
  const nextId = useRef(1);
  const timers = useRef(new Set());
  const [bursts, setBursts] = useState([]);

  useEffect(() => () => {
    for (const tid of timers.current) clearTimeout(tid);
    timers.current.clear();
  }, []);

  useEffect(() => {
    const cur = text ?? '';
    const prev = prevText.current;
    prevText.current = cur;

    if (!enabled || prefersReducedMotion()) return;
    const ta = textareaRef?.current;
    const caret = ta && typeof ta.selectionStart === 'number' ? ta.selectionStart : cur.length;
    const hit = detectSwarmItTrigger(prev, cur, caret);
    if (!hit) return;

    const measured = measureTextareaSpan(ta, hit.start, hit.end);
    if (!measured) return;

    const id = nextId.current++;
    const cursors = buildSwarmCursors(measured.wordRect, measured.caretPos);
    setBursts((list) => [...list.slice(-2), { id, cursors }]);

    const tid = setTimeout(() => {
      timers.current.delete(tid);
      setBursts((list) => list.filter((b) => b.id !== id));
    }, BURST_TTL_MS);
    timers.current.add(tid);
  }, [enabled, text, textareaRef]);

  if (!bursts.length || typeof document === 'undefined') return null;

  return createPortal(
    <div className="swarm-egg-layer" aria-hidden="true">
      {bursts.map((burst) => (
        <div key={burst.id} className="swarm-egg-burst">
          {burst.cursors.map((c) => (
            <span
              key={c.id}
              className="swarm-egg-cursor"
              style={{
                '--sx': `${c.sx.toFixed(1)}px`,
                '--sy': `${c.sy.toFixed(1)}px`,
                '--ax': `${c.ax.toFixed(1)}px`,
                '--ay': `${c.ay.toFixed(1)}px`,
                '--tx': `${c.tx.toFixed(1)}px`,
                '--ty': `${c.ty.toFixed(1)}px`,
                '--rot-a': `${c.rotArc}deg`,
                '--rot-t': `${c.rotHit}deg`,
                '--delay': `${c.delay}ms`,
              }}
            >
              <CursorIcon />
            </span>
          ))}
        </div>
      ))}
    </div>,
    document.body,
  );
}
