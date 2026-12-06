// 系统：这台电脑的 CPU、内存、网络、磁盘与占用最多的程序。数据由客户端每 5 秒采样一次（src/metrics.rs），
// 只保存在内存里：最近 1 小时逐点、最近 24 小时逐分钟；客户端重启后从头开始。
// “看看占用”：看看自己按模块分的占用（主进程、tmux、各个会话、辅助进程），按进程树归属，只在有人看这一页时统计。
// 辅助进程按程序名分组列出；Codex 对话起的后台命令列在各自的会话下面，可以直接停止。
import { Activity, AlertTriangle, Bot, Globe, HardDrive, KeyRound, MessageSquare, RefreshCw } from 'lucide-react';
import { Fragment, useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { LaunchIcon } from '../shared/brands.jsx';
import { can, useMe } from '../shared/me.jsx';
import { PageHead } from '../shared/page.jsx';
import { Link, useRouter } from '../shared/router.jsx';

import { api } from '../shared/api.js';
import { errorText } from '../shared/i18n.js';
import { spanText } from '../shared/time.js';
import { Button, Card, ErrorNote, Skeleton, useConfirm, useToast } from '../shared/ui.jsx';
import { Seg } from './Settings.jsx';

const RANGES = ['5m', '1h', '24h'];
const POLL_MS = 5000;

function fmtBytes(n, digits = 1) {
  if (n == null) return '–';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${i === 0 ? Math.round(v) : v.toFixed(v >= 100 ? 0 : digits)} ${units[i]}`;
}
const fmtRate = (n) => `${fmtBytes(n)}/s`;
const fmtPct = (n) => (n == null ? '–' : `${n < 10 ? n.toFixed(1) : Math.round(n)}%`);

function fmtClock(ms, withSeconds) {
  return new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', ...(withSeconds ? { second: '2-digit' } : {}) });
}

const fmtUptime = (t, secs) => spanText(t, secs * 1000);

/** 把最大值放大到好读的整数刻度（1、2、5 × 10ⁿ，按 1024 进位的字节数也适用）。 */
function niceMax(v) {
  if (!(v > 0)) return 1;
  const p = 10 ** Math.floor(Math.log10(v));
  const f = v / p;
  return (f <= 1 ? 1 : f <= 2 ? 2 : f <= 5 ? 5 : 10) * p;
}

/**
 * 折线图：0 到 max 一根纵轴，横轴是时间。悬停（或手指按住）显示十字线和该时刻每条线的数值。
 * series: [{ key, label, cls }]，cls 决定颜色（styles.css 里的 .viz-s1 / .viz-s2）。
 */
function LineChart({ title, samples, series, max, format, withSeconds, summary }) {
  const ref = useRef(null);
  const [hover, setHover] = useState(null);
  const n = samples.length;
  const top = max ?? niceMax(Math.max(0, ...series.flatMap((s) => samples.map((x) => x[s.key]))));
  const W = 1000;
  const H = 100;
  const x = (i) => (n <= 1 ? W : (i / (n - 1)) * W);
  const y = (v) => H - (Math.min(v, top) / top) * H;
  const path = (key) => samples.map((s, i) => `${i ? 'L' : 'M'}${x(i).toFixed(1)},${y(s[key]).toFixed(1)}`).join('');
  const onMove = (e) => {
    const r = ref.current?.getBoundingClientRect();
    if (!r || n === 0) return;
    const f = Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
    setHover(Math.round(f * (n - 1)));
  };
  const h = hover != null && hover < n ? samples[hover] : null;
  const last = samples[n - 1];
  return (
    <figure className="viz">
      <figcaption className="viz-head">
        <b>{title}</b>
        {series.length > 1 && (
          <span className="viz-legend">
            {series.map((s) => (
              <span key={s.key} className="viz-key">
                <i className={s.cls} aria-hidden="true" />
                {s.label}
              </span>
            ))}
          </span>
        )}
      </figcaption>
      <div className="viz-body">
        <div className="viz-axis" aria-hidden="true">
          <span>{format(top)}</span>
          <span>{format(top / 2)}</span>
          <span>0</span>
        </div>
        <div
          className="viz-plot"
          ref={ref}
          role="img"
          aria-label={summary}
          onPointerMove={onMove}
          onPointerDown={onMove}
          onPointerLeave={() => setHover(null)}
        >
          <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" aria-hidden="true">
            {[0, 0.5, 1].map((g) => (
              <line key={g} className="viz-grid" x1="0" x2={W} y1={H * g} y2={H * g} vectorEffect="non-scaling-stroke" />
            ))}
            {n > 1 && series.length === 1 && <path className={`viz-area ${series[0].cls}`} d={`${path(series[0].key)}L${W},${H}L0,${H}Z`} />}
            {n > 1 && series.map((s) => <path key={s.key} className={`viz-line ${s.cls}`} d={path(s.key)} vectorEffect="non-scaling-stroke" />)}
          </svg>
          {/* 线的末端直接标出当前值（多条线时也能不看颜色认出是哪条） */}
          {last &&
            series.map((s) => (
              <span key={s.key} className="viz-end" style={{ top: `${(y(last[s.key]) / H) * 100}%` }}>
                <i className={s.cls} aria-hidden="true" />
              </span>
            ))}
          {h && (
            <>
              <span className="viz-cross" style={{ left: `${(x(hover) / W) * 100}%` }} aria-hidden="true" />
              {series.map((s) => (
                <span key={s.key} className={`viz-dot ${s.cls}`} style={{ left: `${(x(hover) / W) * 100}%`, top: `${(y(h[s.key]) / H) * 100}%` }} aria-hidden="true" />
              ))}
              <div className={`viz-tip ${x(hover) > W / 2 ? 'left' : ''}`} style={{ left: `${(x(hover) / W) * 100}%` }}>
                <span className="muted">{fmtClock(h.t, withSeconds)}</span>
                {series.map((s) => (
                  <span key={s.key} className="viz-tip-row">
                    <i className={s.cls} aria-hidden="true" />
                    {series.length > 1 && <span className="muted">{s.label}</span>}
                    <b>{format(h[s.key])}</b>
                  </span>
                ))}
              </div>
            </>
          )}
          {n < 2 && <span className="viz-empty muted small">…</span>}
        </div>
      </div>
      <div className="viz-time muted" aria-hidden="true">
        <span>{samples[0] ? fmtClock(samples[0].t, withSeconds) : ''}</span>
        <span>{last ? fmtClock(last.t, withSeconds) : ''}</span>
      </div>
    </figure>
  );
}

function Tile({ label, value, sub }) {
  return (
    <div className="tile">
      <span className="small muted">{label}</span>
      <b className="tile-value">{value}</b>
      {sub && <span className="small muted ellipsis">{sub}</span>}
    </div>
  );
}

/** 用量条：90% 以上标成警告色，并配图标和文字（不只靠颜色）。 */
function Meter({ pct, label }) {
  const full = pct >= 90;
  return (
    <div className="meter" data-full={full || undefined} role="meter" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(pct)} aria-label={label}>
      <span style={{ width: `${Math.min(100, pct)}%` }} />
    </div>
  );
}

function stats(samples, key) {
  const v = samples.map((s) => s[key]);
  if (!v.length) return null;
  return { min: Math.min(...v), max: Math.max(...v), avg: v.reduce((a, b) => a + b, 0) / v.length };
}

/** 占比条（不是用量：不标警告色） */
function Share({ pct, label }) {
  return (
    <div className="meter" role="meter" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(pct)} aria-label={label}>
      <span style={{ width: `${Math.min(100, Math.max(pct > 0 ? 1 : 0, pct))}%` }} />
    </div>
  );
}

/** Codex 对话的一条后台命令：算在会话里，单独一行，能停止（停之前确认） */
function BgRow({ b, share }) {
  const { t } = useTranslation();
  const confirm = useConfirm();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const stop = async () => {
    const ok = await confirm({ title: t('chat.task_stop_title'), body: b.command, confirm: t('chat.task_stop_confirm'), danger: true });
    if (!ok) return;
    setBusy(true);
    try {
      await api.post(`/instances/${b.session}/chat/task/stop`, { tool: b.process_id });
      toast(t('system.own_bg_stopped'));
    } catch (e) {
      toast(errorText(t, e), 'error');
      setBusy(false);
    }
  };
  return (
    <tr className="own-sub">
      <td>
        <span className="own-bg">
          <span className="cell-name small mono" title={b.command}>
            {b.command || t('system.own_bg')}
          </span>
          <Button variant="plain" className="btn-sm" busy={busy} onClick={stop}>
            {t('system.own_bg_stop')}
          </Button>
        </span>
        <span className="cell-name small muted">{t('system.own_bg_sub', { pid: b.pid })}</span>
      </td>
      <td className="num">{b.procs}</td>
      <td className="num">{fmtPct(b.cpu)}</td>
      <td className="num">{fmtBytes(b.mem)}</td>
      <td className="own-share">
        <Share pct={share(b.mem)} label={`${b.command} ${fmtPct(share(b.mem))}`} />
      </td>
    </tr>
  );
}

/**
 * 看看占用：看看自己（客户端主进程、tmux、每个会话、辅助进程）的 CPU 和内存。
 * 卡片：合计、主进程、会话数、最大 / 最小 / 平均会话、tmux、辅助进程；曲线：看看合计；表格：按模块，内存占比。
 */
function OwnUsage({ now, own, sec }) {
  const { t } = useTranslation();
  const l = now.looklook;
  if (!l) {
    return (
      <Card title={t('system.own_title')}>
        <p className="muted small">{t('system.top_loading')}</p>
      </Card>
    );
  }
  const running = l.sessions.filter((s) => s.running);
  const stopped = l.sessions.length - running.length;
  const byMem = [...running].sort((a, b) => b.mem - a.mem);
  const largest = byMem[0];
  const smallest = byMem.length > 1 ? byMem[byMem.length - 1] : null;
  const sessMem = running.reduce((a, s) => a + s.mem, 0);
  const sessCpu = running.reduce((a, s) => a + s.cpu, 0);
  const sessProcs = running.reduce((a, s) => a + s.procs, 0);
  const total = l.total.mem || 1;
  const share = (m) => (m / total) * 100;
  const usage = (u) => `${fmtBytes(u.mem)} · CPU ${fmtPct(u.cpu)}`;
  const sessName = (s) => s.name || s.id;
  const groups = l.helper_groups ?? [];
  const bgOf = (id) => (l.background ?? []).filter((b) => b.session === id);
  const helperSub = l.codex_loaded != null ? t('system.own_codex_loaded', { n: l.codex_loaded }) : groups.map((g) => g.name).join(', ');
  const rows = [
    { key: 'main', label: t('system.own_main'), sub: `PID ${l.main_pid}${l.main_threads != null ? ` · ${t('system.own_threads', { n: l.main_threads })}` : ''}`, u: l.main },
    l.mux && { key: 'mux', label: t('system.own_mux'), sub: 'tmux', u: l.mux },
    l.helpers.procs > 0 && { key: 'helpers', label: t('system.own_helpers'), sub: helperSub, u: l.helpers, groups },
  ].filter(Boolean);
  const ownSummary = (key, f) => {
    const s = stats(own, key);
    return s ? t('system.summary', { name: t('system.own_title'), min: f(s.min), avg: f(s.avg), max: f(s.max) }) : t('system.own_title');
  };
  return (
    <Card title={t('system.own_title')} actions={<span className="small muted">{t('system.process_count', { n: l.total.procs })}</span>}>
      <div className="tiles sys-tiles">
        <Tile label={t('system.own_total')} value={fmtBytes(l.total.mem)} sub={now.mem_total ? t('system.own_of_machine', { p: fmtPct((l.total.mem / now.mem_total) * 100) }) : null} />
        <Tile label={t('system.own_main')} value={fmtBytes(l.main.mem)} sub={t('system.own_up', { when: fmtUptime(t, l.main_uptime) })} />
        <Tile label={t('system.own_sessions')} value={t('system.own_sessions_value', { run: running.length, all: l.sessions.length })} sub={running.length ? `${fmtBytes(sessMem)} · ${t('system.own_procs', { n: sessProcs })}` : t('system.own_no_running')} />
        <Tile label={t('system.own_largest')} value={largest ? fmtBytes(largest.mem) : '–'} sub={largest ? sessName(largest) : t('system.own_no_running')} />
        <Tile label={t('system.own_smallest')} value={smallest ? fmtBytes(smallest.mem) : '–'} sub={smallest ? sessName(smallest) : t('system.own_need_two')} />
        <Tile label={t('system.own_avg')} value={running.length ? fmtBytes(sessMem / running.length) : '–'} sub={running.length ? `CPU ${fmtPct(sessCpu / running.length)}` : null} />
        {l.mux && <Tile label={t('system.own_mux')} value={fmtBytes(l.mux.mem)} sub={`CPU ${fmtPct(l.mux.cpu)}`} />}
        <Tile label={t('system.own_helpers')} value={fmtBytes(l.helpers.mem)} sub={l.helpers.procs ? `${t('system.own_procs', { n: l.helpers.procs })} · CPU ${fmtPct(l.helpers.cpu)}` : t('system.none')} />
      </div>
      <div className="viz-grid-2">
        <LineChart title={t('system.own_cpu_chart')} samples={own} series={[{ key: 'cpu', label: 'CPU', cls: 'viz-s1' }]} format={fmtPct} withSeconds={sec} summary={ownSummary('cpu', fmtPct)} />
        <LineChart title={t('system.own_mem_chart')} samples={own} series={[{ key: 'mem', label: t('system.memory'), cls: 'viz-s2' }]} format={(v) => fmtBytes(v, 0)} withSeconds={sec} summary={ownSummary('mem', fmtBytes)} />
      </div>
      <p className="small muted" style={{ margin: '0 0 12px' }}>
        {t('system.own_since')}
      </p>
      <div className="table-wrap">
        <table className="table own-table">
          <thead>
            <tr>
              <th>{t('system.own_module')}</th>
              <th className="num">{t('system.own_procs_h')}</th>
              <th className="num">{t('system.cpu')}</th>
              <th className="num">{t('system.memory')}</th>
              <th className="own-share-h">{t('system.own_share')}</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <Fragment key={r.key}>
                <tr>
                  <td>
                    <span className="cell-name">{r.label}</span>
                    {r.sub && (
                      <span className="cell-name small muted" title={r.sub}>
                        {r.sub}
                      </span>
                    )}
                  </td>
                  <td className="num">{r.u.procs}</td>
                  <td className="num">{fmtPct(r.u.cpu)}</td>
                  <td className="num">{fmtBytes(r.u.mem)}</td>
                  <td className="own-share">
                    <Share pct={share(r.u.mem)} label={`${r.label} ${fmtPct(share(r.u.mem))}`} />
                  </td>
                </tr>
                {r.groups?.length > 1 &&
                  r.groups.map((g) => (
                    <tr key={g.name} className="own-sub">
                      <td>
                        <span className="cell-name small" title={g.name}>
                          {g.procs > 1 ? t('system.own_group', { name: g.name, n: g.procs }) : g.name}
                        </span>
                      </td>
                      <td className="num">{g.procs}</td>
                      <td className="num">{fmtPct(g.cpu)}</td>
                      <td className="num">{fmtBytes(g.mem)}</td>
                      <td className="own-share">
                        <Share pct={share(g.mem)} label={`${g.name} ${fmtPct(share(g.mem))}`} />
                      </td>
                    </tr>
                  ))}
              </Fragment>
            ))}
            {running.map((s) => (
              <Fragment key={s.id}>
                <tr>
                  <td>
                    <Link to={`/t/${s.id}`} className="own-sess cell-name" title={sessName(s)}>
                      <LaunchIcon launch={s.launch} size={14} />
                      <span className="ellipsis">{sessName(s)}</span>
                    </Link>
                    {s.top && (
                      <span className="cell-name small muted" title={s.top}>
                        {t('system.own_top_proc', { name: s.top })}
                      </span>
                    )}
                  </td>
                  <td className="num">{s.procs}</td>
                  <td className="num">{fmtPct(s.cpu)}</td>
                  <td className="num">{fmtBytes(s.mem)}</td>
                  <td className="own-share">
                    <Share pct={share(s.mem)} label={`${sessName(s)} ${fmtPct(share(s.mem))}`} />
                  </td>
                </tr>
                {bgOf(s.id).map((b) => (
                  <BgRow key={b.process_id} b={b} share={share} />
                ))}
              </Fragment>
            ))}
          </tbody>
        </table>
      </div>
      <p className="small muted" style={{ margin: '8px 0 0' }}>
        {stopped > 0 && `${t('system.own_stopped', { n: stopped })} `}
        {t('system.own_rss_note')} {l.codex_loaded != null && t('system.own_codex_note')}
      </p>
    </Card>
  );
}

/** 运维状态灯（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §12）：一屏 6 盏灯，红/黄灯旁带一键修复或跳转入口。 */
function OpsHealthCard() {
  const { t } = useTranslation();
  const me = useMe();
  const { navigate } = useRouter();
  const toast = useToast();
  const [health, setHealth] = useState(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(null);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      setHealth(await api.get('/ops/health'));
    } catch {
      /* 非管理员或旧版服务端忽略 */
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (can(me, 'admin')) load();
  }, [me, load]);

  if (!can(me, 'admin')) return null;

  const runAction = async (key, fn, doneMsg) => {
    setBusy(key);
    try {
      await fn();
      if (doneMsg) toast(doneMsg);
      await load();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(null);
    }
  };

  const a = health?.agents;
  const q = health?.quota;
  const n = health?.network;
  const f = health?.feishu;
  const d = health?.disk;
  const s = health?.sessions;

  const agentSub = !a
    ? '…'
    : a.broken > 0
      ? t('ops.agents_broken', { n: a.broken })
      : a.installed === 0
        ? t('ops.agents_none')
        : a.updates > 0
          ? t('ops.agents_updates', { installed: a.installed, updates: a.updates })
          : t('ops.agents_ok', { installed: a.installed });

  const quotaSub = !q
    ? '…'
    : q.missing_keys > 0
      ? t('ops.quota_missing_key', { n: q.missing_keys })
      : q.max_used_pct != null
        ? t('ops.quota_used', { pct: Math.round(q.max_used_pct) })
        : t('ops.quota_profiles', { n: (q.profiles?.claude ?? 0) + (q.profiles?.codex ?? 0) + (q.profiles?.agy ?? 0) });

  const netSub = !n
    ? '…'
    : !n.checked
      ? t('ops.network_unchecked')
      : n.blocked > 0
        ? t('ops.network_blocked', { ok: n.ok, total: n.total })
        : t('ops.network_ok', { ok: n.ok, total: n.total });

  const feishuSub = !f
    ? '…'
    : f.state === 'unconfigured'
      ? t('ops.feishu_unconfigured')
      : f.state === 'disconnected'
        ? t('ops.feishu_disconnected')
        : f.state === 'degraded'
          ? t('ops.feishu_degraded')
          : t('ops.feishu_connected', { groups: f.groups_bound ?? 0 });

  const diskSub = !d || d.free_gb == null
    ? '…'
    : t('ops.disk_summary', { free: d.free_gb, pct: Math.round(d.used_pct ?? 0) });

  const sessSub = !s
    ? '…'
    : t('ops.sessions_summary', { running: s.running ?? 0, waiting: s.waiting ?? 0, mem: Math.round(s.mem_pct ?? 0) });

  const lights = health
    ? [
        {
          key: 'agents',
          icon: Bot,
          title: t('ops.light_agents'),
          status: a.status,
          sub: agentSub,
          action: a.updates > 0 || a.broken > 0 || a.installed === 0
            ? { label: t('ops.fix_agents'), onClick: () => navigate('/ai#agent-updates') }
            : { label: t('ops.check_agents'), onClick: () => runAction('agents', () => api.post('/agent-updates/check'), t('ops.checked')) },
        },
        {
          key: 'quota',
          icon: KeyRound,
          title: t('ops.light_quota'),
          status: q.status,
          sub: quotaSub,
          action: { label: t('ops.fix_quota'), onClick: () => navigate('/ai#claude') },
        },
        {
          key: 'network',
          icon: Globe,
          title: t('ops.light_network'),
          status: n.status,
          sub: netSub,
          action: { label: t('ops.fix_network'), onClick: () => runAction('network', () => api.post('/ai/network-check'), t('ops.network_done')) },
        },
        {
          key: 'feishu',
          icon: MessageSquare,
          title: t('ops.light_feishu'),
          status: f.status,
          sub: feishuSub,
          action: f.configured
            ? { label: t('ops.fix_feishu_reconnect'), onClick: () => runAction('feishu', () => api.post('/ops/feishu/reconnect'), t('ops.feishu_reconnecting')) }
            : { label: t('ops.fix_feishu_setup'), onClick: () => navigate('/ai#notify') },
        },
        {
          key: 'disk',
          icon: HardDrive,
          title: t('ops.light_disk'),
          status: d.status,
          sub: diskSub,
          action: { label: t('ops.fix_disk'), onClick: () => document.getElementById('sys-disks')?.scrollIntoView({ behavior: 'smooth' }) },
        },
        {
          key: 'sessions',
          icon: Activity,
          title: t('ops.light_sessions'),
          status: s.status,
          sub: sessSub,
          action: { label: t('ops.fix_sessions'), onClick: () => navigate('/sessions') },
        },
      ]
    : [];

  return (
    <Card
      title={t('ops.health_title')}
      desc={t('ops.health_sub')}
      actions={
        <Button variant="ghost" className="btn-sm" icon={RefreshCw} busy={loading && !busy} onClick={load}>
          {t('action.refresh')}
        </Button>
      }
    >
      {!health ? (
        <Skeleton height={110} />
      ) : (
        <div className="ops-grid">
          {lights.map(({ key, icon: Icon, title, status, sub, action }) => (
            <div key={key} className={`ops-tile ops-${status}`}>
              <div className="ops-tile-head">
                <span className={`ops-dot ops-dot-${status}`} aria-hidden="true" />
                <Icon size={15} className="ops-tile-ic" aria-hidden="true" />
                <b className="grow ellipsis">{title}</b>
                <span className={`ops-pill ops-pill-${status}`}>{t(`ops.status_${status}`)}</span>
              </div>
              <p className="ops-tile-sub small muted">{sub}</p>
              <div className="ops-tile-act">
                <Button
                  variant={status === 'red' ? 'primary' : 'ghost'}
                  className="btn-sm"
                  busy={busy === key}
                  disabled={Boolean(busy && busy !== key)}
                  onClick={action.onClick}
                >
                  {action.label}
                </Button>
              </div>
            </div>
          ))}
        </div>
      )}
    </Card>
  );
}

export default function System() {
  const { t } = useTranslation();
  const [range, setRange] = useState(() => {
    try {
      return RANGES.includes(localStorage.getItem('ll-system-range')) ? localStorage.getItem('ll-system-range') : '5m';
    } catch {
      return '5m';
    }
  });
  const [data, setData] = useState(null);
  const [error, setError] = useState(null);
  useEffect(() => {
    try {
      localStorage.setItem('ll-system-range', range);
    } catch {
      /* 隐私模式 */
    }
    let alive = true;
    const load = () =>
      api
        .get(`/metrics?range=${range}`)
        .then((d) => alive && (setData(d), setError(null)))
        .catch((e) => alive && setError(e));
    load();
    const id = setInterval(load, POLL_MS);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, [range]);

  const head = (
    <PageHead
      title={t('system.title')}
      sub={data?.now?.t > 0 ? [data.now.cpu_brand, t('system.cores', { n: data.now.cores.length }), t('system.uptime', { when: fmtUptime(t, data.now.uptime) })].filter(Boolean).join(' · ') : null}
      perDevice
    >
      <Seg value={range} label={t('system.range')} onChange={setRange} options={RANGES.map((r) => [r, t(`system.range_${r}`)])} />
    </PageHead>
  );
  if (!data || !(data.now?.t > 0)) {
    return (
      <>
        {head}
        <OpsHealthCard />
        <ErrorNote error={error} />
        {!error && <p className="muted small">{t('system.warming')}</p>}
        <Skeleton height={96} />
        <Skeleton height={220} style={{ marginTop: 16 }} />
      </>
    );
  }
  const { now, series: samples } = data;
  const sec = data.step < 60;
  const memPct = now.mem_total ? (now.mem_used / now.mem_total) * 100 : 0;
  const cpuS = stats(samples, 'cpu');
  const memS = stats(samples, 'mem');
  const summary = (name, s, f) => (s ? t('system.summary', { name, min: f(s.min), avg: f(s.avg), max: f(s.max) }) : name);
  return (
    <>
      {head}
      <OpsHealthCard />
      <ErrorNote error={error} />
      <div className="tiles sys-tiles">
        <Tile label={t('system.cpu')} value={fmtPct(now.cpu)} sub={cpuS && t('system.peak', { v: fmtPct(cpuS.max) })} />
        <Tile label={t('system.memory')} value={fmtPct(memPct)} sub={`${fmtBytes(now.mem_used)} / ${fmtBytes(now.mem_total)}`} />
        {(now.swap_total > 0 || !now.load) && (
          <Tile label={t('system.swap')} value={now.swap_total ? fmtPct((now.swap_used / now.swap_total) * 100) : '–'} sub={now.swap_total ? `${fmtBytes(now.swap_used)} / ${fmtBytes(now.swap_total)}` : t('system.none')} />
        )}
        <Tile label={t('system.network')} value={`↓ ${fmtRate(now.rx)}`} sub={`↑ ${fmtRate(now.tx)}`} />
        {now.load && (
          <Tile label={t('system.load')} value={now.load[0].toFixed(2)} sub={`${now.load[1].toFixed(2)} · ${now.load[2].toFixed(2)}`} />
        )}
      </div>
      <Card>
        <div className="viz-grid-2">
          <LineChart title={t('system.cpu')} samples={samples} series={[{ key: 'cpu', label: t('system.cpu'), cls: 'viz-s1' }]} max={100} format={fmtPct} withSeconds={sec} summary={summary(t('system.cpu'), cpuS, fmtPct)} />
          <LineChart
            title={t('system.memory')}
            samples={samples}
            series={
              now.swap_total > 0
                ? [
                    { key: 'mem', label: t('system.memory'), cls: 'viz-s1' },
                    { key: 'swap', label: t('system.swap'), cls: 'viz-s2' },
                  ]
                : [{ key: 'mem', label: t('system.memory'), cls: 'viz-s1' }]
            }
            max={100}
            format={fmtPct}
            withSeconds={sec}
            summary={
              now.swap_total > 0
                ? `${summary(t('system.memory'), memS, fmtPct)}; ${summary(t('system.swap'), stats(samples, 'swap'), fmtPct)}`
                : summary(t('system.memory'), memS, fmtPct)
            }
          />
        </div>
        <LineChart
          title={t('system.network')}
          samples={samples}
          series={[
            { key: 'rx', label: t('system.download'), cls: 'viz-s1' },
            { key: 'tx', label: t('system.upload'), cls: 'viz-s2' },
          ]}
          format={fmtRate}
          withSeconds={sec}
          summary={`${summary(t('system.download'), stats(samples, 'rx'), fmtRate)}; ${summary(t('system.upload'), stats(samples, 'tx'), fmtRate)}`}
        />
        {data.step >= 60 && <p className="small muted" style={{ margin: '8px 0 0' }}>{t('system.averaged')}</p>}
      </Card>
      <OwnUsage now={now} own={data.own ?? []} sec={data.step < 60 || range !== '24h'} />
      <Card title={t('system.per_core')}>
        <div className="cores">
          {now.cores.map((c, i) => (
            <div key={i} className="core" title={`#${i + 1} · ${fmtPct(c)}`}>
              <span className="core-bar" style={{ height: `${Math.max(2, c)}%` }} />
              <span className="sr-only">{`#${i + 1} ${fmtPct(c)}`}</span>
            </div>
          ))}
        </div>
      </Card>
      <Card id="sys-disks" title={t('system.disks')}>
        {now.disks.length === 0 ? (
          <p className="muted small">{t('system.none')}</p>
        ) : (
          <div className="stack">
            {now.disks.map((d) => {
              const used = d.total - d.available;
              const pct = (used / d.total) * 100;
              return (
                <div key={d.mount} className="disk">
                  <div className="between small" style={{ gap: 8 }}>
                    <span className="mono ellipsis">
                      {d.mount} <span className="muted">{d.fs}</span>
                    </span>
                    <span className="nowrap">
                      {pct >= 90 && (
                        <span className="warn-text">
                          <AlertTriangle size={14} aria-hidden="true" style={{ verticalAlign: '-2px' }} /> {t('system.disk_full')}{' '}
                        </span>
                      )}
                      {t('system.disk_free', { free: fmtBytes(d.available), total: fmtBytes(d.total) })}
                    </span>
                  </div>
                  <Meter pct={pct} label={`${d.mount} ${fmtPct(pct)}`} />
                </div>
              );
            })}
          </div>
        )}
      </Card>
      <Card title={t('system.top')} actions={now.processes != null && <span className="small muted">{t('system.process_count', { n: now.processes })}</span>}>
        {now.top.length === 0 ? (
          <p className="muted small">{t('system.top_loading')}</p>
        ) : (
          <div className="table-wrap">
            <table className="table">
              <thead>
                <tr>
                  <th>{t('system.process')}</th>
                  <th className="num">PID</th>
                  <th className="num">{t('system.cpu')}</th>
                  <th className="num">{t('system.memory')}</th>
                </tr>
              </thead>
              <tbody>
                {now.top.map((p) => (
                  <tr key={p.pid}>
                    <td>
                      <span className="cell-name" title={p.name}>
                        {p.name}
                      </span>
                    </td>
                    <td className="num mono muted">{p.pid}</td>
                    <td className="num">{fmtPct(p.cpu)}</td>
                    <td className="num">{fmtBytes(p.mem)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>
    </>
  );
}
