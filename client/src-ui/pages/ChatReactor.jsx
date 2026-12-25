// 对话的“上下文视图”（反应堆，docs/CHAT_REACTOR_2026-12-08.md）：默认不开，在“用量”里打开，每台设备自己记。
// 侧栏“上下文”标签：一个圆环，每段弧是当前上下文里的一条消息 / 一次工具调用（按文字长度估、按工具报的总数缩放），
// 子代理、后台命令是绕着转的卫星；悬停对话里的一条，对应的弧亮起；点弧跳到对话里那一条（收起的处理过程会展开）。
// 手机和侧栏关着时，对话顶上一条细的“拉直的环”，点开侧栏。
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Activity, Bot, ListTodo } from 'lucide-react';
import { api, selectedDevice, terminalDevice } from '../shared/api.js';
import { readInstanceUsage, subscribeUsage, usageDeviceKey, writeInstanceUsage } from '../shared/usageCache.js';
import { contextGauge, contextSegments, conversationAgents, fitSegments, latestTodos, segmentCats, toolSummary, tokens } from '../shared/chat.js';

const KEY = 'looklook.chat-reactor';
const EV = 'll-chat-reactor';
let memo = false; // localStorage 不能用时只在这次打开里记着
const readOn = () => {
  try {
    return localStorage.getItem(KEY) === '1';
  } catch {
    return memo;
  }
};

/** 上下文视图开没开：[on, set]；同一页面里的几个对话一起变 */
export function useReactor() {
  const [on, setOn] = useState(readOn);
  useEffect(() => {
    const f = () => setOn(readOn());
    window.addEventListener(EV, f);
    window.addEventListener('storage', f);
    return () => {
      window.removeEventListener(EV, f);
      window.removeEventListener('storage', f);
    };
  }, []);
  const set = useCallback((v) => {
    memo = Boolean(v);
    try {
      if (v) localStorage.setItem(KEY, '1');
      else localStorage.removeItem(KEY);
    } catch {
      /* 存不了：memo 记着 */
    }
    window.dispatchEvent(new Event(EV));
  }, []);
  return [on, set];
}

/** 对话里的某一行（chatRows 的 key）：先让收起的处理过程展开，再滚过去闪一下 */
export function revealRow(id, key, root = document) {
  window.dispatchEvent(new CustomEvent(`ll-chat-reveal:${id}`, { detail: key }));
  requestAnimationFrame(() =>
    requestAnimationFrame(() => {
      const el = rowEl(root, key);
      if (!el) return;
      el.scrollIntoView({ block: 'center', behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
      el.classList.remove('chat-rk-flash');
      void el.offsetWidth;
      el.classList.add('chat-rk-flash');
      setTimeout(() => el.classList.remove('chat-rk-flash'), 1800);
    }),
  );
}
const rowEl = (root, key) => root.querySelector(`.chat-list .chat-rk[data-rk="${CSS.escape(key)}"]`)?.nextElementSibling ?? null;

/** 指针下面的是对话里的哪一行：往上找到列表里的一项，再往前找它前面的标记 */
function rowKeyAt(target) {
  let el = target;
  while (el && el.parentElement && !el.parentElement.matches('.chat-items, .chat-work-body, .chat-work-tail')) el = el.parentElement;
  for (let p = el; p; p = p.previousElementSibling) if (p.classList?.contains('chat-rk')) return p.dataset.rk;
  return null;
}

const R0 = 128;
const SW = 24;
const A0 = -Math.PI / 2;
const TAU = Math.PI * 2;
const pt = (r, a) => [r * Math.cos(a), r * Math.sin(a)];
function arc(r, a0, a1) {
  const p = pt(r, a0);
  const q = pt(r, a1);
  return `M${p[0].toFixed(2)} ${p[1].toFixed(2)}A${r} ${r} 0 ${a1 - a0 > Math.PI ? 1 : 0} 1 ${q[0].toFixed(2)} ${q[1].toFixed(2)}`;
}
const catColor = (cat) => `var(--rk-${cat}, var(--k-${cat}, var(--muted)))`;

/** 上下文的总数、窗口、压缩点（和对话框里的小圆环同一个算法）+ 各段 */
function useSegments(items, usage, used) {
  const raw = useMemo(() => contextSegments(items), [items]);
  return useMemo(() => {
    const g = contextGauge(used || 0, usage?.window, usage?.compact);
    const fit = fitSegments(raw.segs, used || 0);
    // 整圈：窗口；不知道窗口时按压缩点；都不知道按现在用了多少（满圈）
    const full = g.window || g.at || fit.total || 1;
    return { ...fit, g, full, compacted: raw.compacted };
  }, [raw, usage, used]);
}

function useUsage(id, deps) {
  const device = usageDeviceKey(terminalDevice(id) ?? selectedDevice());
  const [d, setD] = useState(() => readInstanceUsage(device, id));
  useEffect(() => {
    setD(readInstanceUsage(device, id));
  }, [device, id]);
  useEffect(() => subscribeUsage((detail) => {
    if (detail.device !== device) return;
    if (detail.kind === 'instance' && detail.id !== id) return;
    setD((prev) => {
      if (detail.kind === 'profile') {
        const pid = prev?.profile_id || prev?.account?.id;
        if (prev?.agent !== detail.agent || pid !== detail.profileId) return prev;
      }
      return readInstanceUsage(device, id);
    });
  }), [device, id]);
  useEffect(() => {
    let alive = true;
    api.get(`/instances/${id}/chat/usage`).then(
      (x) => alive && setD(writeInstanceUsage(device, id, x)),
      () => {},
    );
    return () => {
      alive = false;
    };
  }, [device, id, ...deps]); // eslint-disable-line react-hooks/exhaustive-deps
  return d;
}

function useTasks(id, on) {
  const [d, setD] = useState(null);
  useEffect(() => {
    if (!on) return undefined;
    let alive = true;
    const load = () =>
      api.get(`/instances/${id}/chat/tasks`).then(
        (x) => alive && setD(x),
        () => {},
      );
    load();
    const iv = setInterval(load, 3000);
    return () => {
      alive = false;
      clearInterval(iv);
    };
  }, [id, on]);
  return d;
}

function segLabel(t, s) {
  const cat = t(`chat.reactor_cat.${s.cat}`, { defaultValue: s.cat });
  if (!s.name) return cat;
  const sum = toolSummary(s.name, s.input ?? {});
  return sum ? `${cat} · ${sum}` : cat;
}

/**
 * 侧栏“上下文”标签。onAgent(a)：打开子代理的详情（任务 / 代理栏）；onTab(tab)：换侧栏标签；
 * overlay()：侧栏现在是不是盖在对话上面（窄屏），是的话点弧跳过去之前先关掉侧栏（onClose）。
 */
export function ReactorTab({ id, status, items, agentId, onAgent, onTab, onClose }) {
  const { t } = useTranslation();
  const [, setOn] = useReactor();
  const box = useRef(null);
  const live = status?.phase === 'running' || status?.phase === 'approval';
  const usage = useUsage(id, [status?.context, status?.actual_model]);
  const used = status?.context || usage?.context || 0;
  const { segs, base, g, full, compacted } = useSegments(items, usage, used);
  const tasks = useTasks(id, agentId === 'claude');
  const agents = useMemo(() => (agentId === 'claude' ? tasks?.agents ?? [] : conversationAgents(items, live, agentId)), [agentId, tasks, items, live]);
  const shells = tasks?.shells ?? [];
  const todos = useMemo(() => latestTodos(items), [items]);
  const touch = typeof matchMedia !== 'undefined' && matchMedia('(pointer: coarse)').matches;
  // 亮着的：环上悬停的那段（hover），或者对话里悬停的那一行（rowKey），或者明细里悬停的类别（cat）
  const [hover, setHover] = useState(null);
  const [rowKey, setRowKey] = useState(null);
  const [cat, setCat] = useState(null);
  const view = () => box.current?.closest('.chat-view') ?? document;
  // 对话 → 环：悬停对话里的一行
  useEffect(() => {
    const list = box.current?.closest('.chat-view')?.querySelector('.chat-list');
    if (!list || touch) return undefined;
    const over = (e) => setRowKey(rowKeyAt(e.target));
    const out = () => setRowKey(null);
    list.addEventListener('mouseover', over);
    list.addEventListener('mouseleave', out);
    return () => {
      list.removeEventListener('mouseover', over);
      list.removeEventListener('mouseleave', out);
    };
  }, [touch]);
  // 环 → 对话：悬停的那段在对话里也亮
  useEffect(() => {
    if (!hover) return undefined;
    const el = rowEl(view(), hover.key);
    el?.classList.add('chat-rk-hl');
    return () => el?.classList.remove('chat-rk-hl');
  }, [hover]); // eslint-disable-line react-hooks/exhaustive-deps
  const go = (s) => {
    const aside = box.current?.closest('.chat-side');
    if (aside && getComputedStyle(aside).position === 'absolute') onClose?.();
    revealRow(id, s.key, view());
  };
  // 环上的各段
  let a = A0;
  const arcs = [];
  const all = base ? [{ id: '__base', key: null, cat: 'base', tok: base }, ...segs] : segs;
  for (const s of all) {
    const span = (s.tok / full) * TAU;
    const gap = Math.min(0.006, span / 4);
    if (span > 0.0005) arcs.push({ s, d: arc(R0, a + gap, Math.max(a + gap + 0.0005, a + span - gap)) });
    a += span;
  }
  const lit = (s) => (hover ? hover.id === s.id : rowKey ? s.key === rowKey : cat ? s.cat === cat : false);
  const dim = Boolean(hover || rowKey || cat);
  // 百分比和对话框里的小圆环一致（设了压缩点就按压缩点算）；整圈是最大窗口，压缩点画一根刻度
  const pct = g.pct;
  const tickA = g.at && g.window && g.at < g.window ? A0 + (g.at / g.window) * TAU : null;
  // 卫星：子代理里圈、后台命令外圈
  const sats = [
    ...agents.map((x, i) => ({ k: 'agent', key: x.id ?? x.tool_use_id ?? i, r: 190, a: A0 + 0.9 + i * (TAU / Math.max(5, agents.length)), run: x.state === 'running', label: x.description || x.type || t('chat.agents_title'), open: () => onAgent(x) })),
    ...shells.map((x, i) => ({ k: 'bg', key: x.tool_use_id ?? x.command ?? i, r: 226, a: A0 + 2.4 + i * (TAU / Math.max(6, shells.length)), run: x.state === 'running', label: x.description || x.command, open: () => onTab('tasks') })),
  ];
  const spinning = sats.some((x) => x.run);
  const cats = segmentCats(segs, base);
  const maxCat = cats[0]?.[1] || 1;
  const rowSegs = rowKey ? segs.filter((s) => s.key === rowKey) : [];
  const info = !hover && rowSegs.length ? `${segLabel(t, rowSegs[0])}${rowSegs.length > 1 ? ` +${rowSegs.length - 1}` : ''} · ${t('chat.reactor_about', { n: tokens(rowSegs.reduce((n, s) => n + s.tok, 0)) })}` : hover ? `${hover.cat === 'base' ? t('chat.reactor_base') : segLabel(t, hover)} · ${t('chat.reactor_about', { n: tokens(hover.tok) })}` : t(touch ? 'chat.reactor_hint_touch' : 'chat.reactor_hint');
  return (
    <div className="chat-rx" ref={box}>
      <div className="chat-rx-hero">
        <p className="chat-rx-info ellipsis" aria-live="polite">{info}</p>
        <svg className="chat-rx-ring" viewBox="-250 -250 500 500" data-dim={dim ? '' : undefined} role="img" aria-label={t('chat.reactor_ring', { used: tokens(used), pct })}>
          <defs>
            <filter id={`rxg-${id}`} x="-50%" y="-50%" width="200%" height="200%">
              <feGaussianBlur stdDeviation="7" />
            </filter>
          </defs>
          <circle r={R0 + 64} className="chat-rx-core" />
          <circle r="190" className="chat-rx-orbit" />
          <circle r="226" className="chat-rx-orbit" />
          <circle r={R0} fill="none" stroke="var(--panel-2)" strokeWidth={SW} />
          <g filter={`url(#rxg-${id})`} opacity=".4">
            {arcs.map(({ s, d }) => (
              <path key={s.id} d={d} fill="none" stroke={catColor(s.cat)} strokeWidth={SW} />
            ))}
          </g>
          {arcs.map(({ s, d }) => (
            <path
              key={s.id}
              d={d}
              className="chat-rx-seg"
              data-lit={lit(s) ? '' : undefined}
              data-run={s.run ? '' : undefined}
              stroke={catColor(s.cat)}
              strokeWidth={SW}
              onMouseEnter={() => setHover(s)}
              onMouseLeave={() => setHover(null)}
              onClick={() => (s.key ? go(s) : onTab('usage'))}
            >
              <title>{`${s.cat === 'base' ? t('chat.reactor_base') : segLabel(t, s)} · ${t('chat.reactor_about', { n: tokens(s.tok) })}`}</title>
            </path>
          ))}
          {tickA != null && (
            <>
              <line x1={pt(R0 - 22, tickA)[0]} y1={pt(R0 - 22, tickA)[1]} x2={pt(R0 + 22, tickA)[0]} y2={pt(R0 + 22, tickA)[1]} className="chat-rx-tick" />
              <text x={pt(R0 + 40, tickA)[0]} y={pt(R0 + 40, tickA)[1]} className="chat-rx-lbl" textAnchor={Math.cos(tickA) < 0 ? 'end' : 'start'}>
                {t('chat.reactor_compact_at', { n: tokens(g.at) })}
              </text>
            </>
          )}
          <text y="-8" textAnchor="middle" className="chat-rx-big">{used ? tokens(used) : '—'}</text>
          <text y="26" textAnchor="middle" className="chat-rx-sub">{g.total ? t('chat.reactor_of', { total: tokens(g.total), pct }) : t('chat.reactor_no_window')}</text>
          {g.at > used && <text y="52" textAnchor="middle" className="chat-rx-sub2">{t('chat.reactor_left', { n: tokens(g.at - used) })}</text>}
          <g className="chat-rx-sats" data-spin={spinning ? '' : undefined}>
            {sats.map((x) => {
              const [sx, sy] = pt(x.r, x.a);
              return (
                <g key={`${x.k}:${x.key}`} transform={`translate(${sx.toFixed(1)} ${sy.toFixed(1)})`}>
                  <g className="chat-rx-sat" data-run={x.run ? '' : undefined} style={{ '--c': catColor(x.k) }} role="button" tabIndex={0} onClick={x.open} onKeyDown={(e) => (e.key === 'Enter' || e.key === ' ') && x.open()}>
                    <circle r="26" className="chat-rx-sat-hit" />
                    {x.run && <circle r="20" className="chat-rx-sat-halo" />}
                    <circle r={x.k === 'agent' ? 12 : 8} className="chat-rx-sat-dot" />
                    {x.run && (
                      <text y={x.k === 'agent' ? 34 : 30} textAnchor="middle" className="chat-rx-lbl">
                        {String(x.label).slice(0, 12)}
                      </text>
                    )}
                    <title>{x.label}</title>
                  </g>
                </g>
              );
            })}
          </g>
        </svg>
        <p className="chat-note chat-rx-est">{compacted ? `${t('chat.reactor_compacted')} · ` : ''}{t('chat.reactor_est')}</p>
      </div>

      <section className="side-section">
        <h4 className="chat-side-title">{t('chat.reactor_breakdown')}</h4>
        <div className="side-card chat-rx-cats" onMouseLeave={() => setCat(null)}>
          {cats.map(([c, n]) => (
            <button
              key={c}
              type="button"
              onMouseEnter={() => setCat(c)}
              onClick={() => {
                if (c === 'base') return onTab('usage');
                const big = segs.filter((s) => s.cat === c).sort((x, y) => y.tok - x.tok)[0];
                if (big) go(big);
              }}
            >
              <i style={{ background: catColor(c) }} />
              <span className="ellipsis">{c === 'base' ? t('chat.reactor_base') : t(`chat.reactor_cat.${c}`, { defaultValue: c })}</span>
              <span className="chat-rx-bar">
                <span style={{ width: `${(n / maxCat) * 100}%`, background: catColor(c) }} />
              </span>
              <em>{tokens(n)}</em>
            </button>
          ))}
          {!cats.length && <p className="chat-note">{t('chat.reactor_empty')}</p>}
        </div>
      </section>

      {agents.length > 0 && (
        <section className="side-section">
          <h4 className="chat-side-title">
            <Bot size={14} aria-hidden="true" /> {t('chat.agents_title')}
          </h4>
          <div className="side-card chat-rx-list">
            {agents.map((x, i) => (
              <button key={x.id ?? x.tool_use_id ?? i} type="button" data-run={x.state === 'running' ? '' : undefined} style={{ '--c': catColor('agent') }} onClick={() => onAgent(x)}>
                <i />
                <span className="ellipsis">{x.description || x.type || t('chat.agents_title')}</span>
                <em>{t(`chat.state_${x.state}`, { defaultValue: x.state })}</em>
              </button>
            ))}
          </div>
        </section>
      )}
      {shells.length > 0 && (
        <section className="side-section">
          <h4 className="chat-side-title">
            <Activity size={14} aria-hidden="true" /> {t('chat.shells_title')}
          </h4>
          <div className="side-card chat-rx-list">
            {shells.map((x, i) => (
              <button key={x.tool_use_id ?? i} type="button" data-run={x.state === 'running' ? '' : undefined} style={{ '--c': catColor('bg') }} onClick={() => onTab('tasks')}>
                <i />
                <span className="ellipsis mono">{x.command}</span>
                <em>{t(`chat.state_${x.state}`, { defaultValue: x.state })}</em>
              </button>
            ))}
          </div>
        </section>
      )}
      {todos?.length > 0 && (
        <section className="side-section">
          <h4 className="chat-side-title">
            <ListTodo size={14} aria-hidden="true" /> {t('chat.reactor_todos')}
            <span className="chat-note">
              {todos.filter((x) => x.status === 'completed').length} / {todos.length}
            </span>
          </h4>
          <ul className="side-card chat-rx-todos">
            {todos.map((x, i) => (
              <li key={i} data-s={x.status}>
                {x.status === 'in_progress' ? x.activeForm || x.content : x.content}
              </li>
            ))}
          </ul>
        </section>
      )}
      <button type="button" className="btn btn-plain btn-sm chat-rx-off" onClick={() => { setOn(false); onTab('usage'); }}>
        {t('chat.reactor_turn_off')}
      </button>
    </div>
  );
}

/** 对话顶上那条拉直的环（侧栏的“上下文”没开着时）：点开侧栏 */
export function ReactorStrip({ items, used, usage, onOpen }) {
  const { t } = useTranslation();
  const u = used || usage?.context || 0;
  const { segs, base, g, full } = useSegments(items, usage, u);
  if (!u) return null;
  const pct = g.pct;
  const label = t('chat.reactor_strip', { pct, used: tokens(u) });
  return (
    <button type="button" className="chat-rx-strip" onClick={onOpen} aria-label={label} title={label}>
      <span className="chat-rx-strip-bar">
        {base > 0 && <i style={{ width: `${(base / full) * 100}%`, background: catColor('base') }} />}
        {segs.map((s) => (
          <i key={s.id} data-run={s.run ? '' : undefined} style={{ width: `${(s.tok / full) * 100}%`, background: catColor(s.cat) }} />
        ))}
        {g.at && g.window && g.at < g.window && <b style={{ left: `${(g.at / g.window) * 100}%` }} />}
      </span>
      <span className="chat-rx-strip-pct">{pct}%</span>
    </button>
  );
}
