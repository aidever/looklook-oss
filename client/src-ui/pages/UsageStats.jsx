import { saveExport } from '../shared/DownloadManager.jsx';
// 用量洞察台：Editorial 英雄账单卡（一句话总结 + 环比 + Token 构成色带）+ SVG 堆叠趋势图 +
// Bento 双栏（左：消耗去向排行与下钻；右：工具占比、缓存效率环与账号速度赛跑）。
import { useUsageDevices, UsageDevices } from './UsageDevices.jsx';
import { mergeUsage } from '../shared/usageDevices.js';
import Select from '../shared/Select.jsx';
import { ArrowLeft, ChevronRight, Download, Gauge, Layers, RefreshCw, Sparkles, Tag, Zap } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api } from '../shared/api.js';
import { hasCostValue, loadUsageWindow, matchesUsage, metricRank, priceCoverage, sessionList, usageWindowState } from '../shared/usageInsights.js';
import UsageChange, { offset } from './UsageChange.jsx';
import './UsageInsights.css';
import { formatTime } from '../shared/time.js';
import { Button, ErrorNote, Skeleton, useAction, useLoad } from '../shared/ui.jsx';

const RANGES = [1, 7, 30, 90, 365];
const AGENT_NAME = { claude: 'Claude Code', codex: 'Codex', agy: 'Antigravity' };
const AGENT_COLOR = { claude: 'var(--brand)', codex: 'var(--brand-2)', agy: 'var(--ok)' };
const agentName = (a) => AGENT_NAME[a] ?? a;
const agentColor = (a) => AGENT_COLOR[a] ?? 'var(--info)';
const VIEWS = ['projects', 'accounts', 'models', 'agents', 'sessions'];

function money(n) {
  if (!n) return '$0';
  return n < 0.01 ? '<$0.01' : `$${n.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

const costText = (row) => (hasCostValue(row) ? money(row.cost) : '—');
const speed = (value) => (Number.isFinite(value) ? (value > 0 && value < 0.1 ? '<0.1' : value.toFixed(1)) : '—');

function tokens(n) {
  if (n >= 1e9) return `${(n / 1e9).toFixed(2)}B`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(1)}K`;
  return String(n ?? 0);
}

const pct = (x) => `${Math.round(x * 100)}%`;

function hitRate(s) {
  const all = (s?.input ?? 0) + (s?.cache_read ?? 0) + (s?.cache_write ?? 0);
  return all ? s.cache_read / all : null;
}

const baseName = (dir) => (dir ? dir.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || dir : '');

function deltaBadge(change, metric) {
  const cur = change?.current?.[metric];
  const prev = change?.previous?.[metric];
  if (!Number.isFinite(cur) || !Number.isFinite(prev) || prev <= 0) return null;
  const ratio = (cur - prev) / prev;
  const p = Math.round(Math.abs(ratio) * 100);
  if (p === 0) return null;
  return { up: ratio > 0, text: `${ratio > 0 ? '↑' : '↓'} ${p}%` };
}

/** Token 构成比例色带（输入 / 读缓存 / 写缓存 / 输出） */
function TokenRibbon({ total }) {
  const { t } = useTranslation();
  const parts = [
    { key: 'cache_read', val: total?.cache_read ?? 0, label: t('usage.ribbon_cache_read'), cls: 'seg-cache-read' },
    { key: 'input', val: total?.input ?? 0, label: t('usage.col_input'), cls: 'seg-input' },
    { key: 'cache_write', val: total?.cache_write ?? 0, label: t('usage.ribbon_cache_write'), cls: 'seg-cache-write' },
    { key: 'output', val: total?.output ?? 0, label: t('usage.col_output'), cls: 'seg-output' },
  ].filter((p) => p.val > 0);
  const sum = parts.reduce((acc, p) => acc + p.val, 0);
  if (!sum) return null;
  return (
    <div className="ux-ribbon-wrap">
      <div className="ux-ribbon" role="img" aria-label={parts.map((p) => `${p.label} ${tokens(p.val)}`).join(', ')}>
        {parts.map((p) => (
          <i key={p.key} className={p.cls} style={{ flexGrow: p.val }} title={`${p.label}: ${tokens(p.val)} (${pct(p.val / sum)})`} />
        ))}
      </div>
      <div className="ux-ribbon-legend small muted">
        {parts.map((p) => (
          <span key={p.key}>
            <i className={`ux-dot ${p.cls}`} aria-hidden="true" />
            {p.label} <b>{tokens(p.val)}</b>
          </span>
        ))}
      </div>
    </div>
  );
}

/** 缓存命中率环形仪表 */
function CacheRing({ rate, cacheRead }) {
  const { t } = useTranslation();
  const r = 24;
  const c = 2 * Math.PI * r;
  const filled = rate == null ? 0 : Math.min(Math.max(rate, 0), 1) * c;
  return (
    <div className="ux-ring-card">
      <svg className="ux-ring" viewBox="0 0 60 60" width="56" height="56" aria-hidden="true">
        <circle className="ux-ring-bg" cx="30" cy="30" r={r} fill="none" strokeWidth="6" />
        <circle
          className="ux-ring-fg"
          cx="30"
          cy="30"
          r={r}
          fill="none"
          strokeWidth="6"
          strokeLinecap="round"
          strokeDasharray={`${filled} ${c}`}
          transform="rotate(-90 30 30)"
        />
        <text x="30" y="34" textAnchor="middle" className="ux-ring-txt">
          {rate == null ? '—' : pct(rate)}
        </text>
      </svg>
      <div className="ux-ring-meta">
        <div className="ux-ring-title">{t('usage.cache_hit_title')}</div>
        <div className="small muted">
          {cacheRead > 0 ? t('usage.cache_read_sub', { n: tokens(cacheRead) }) : t('usage.col_cache')}
        </div>
      </div>
    </div>
  );
}

/** 现代圆角堆叠柱状趋势图（SVG 网格线 + 交互高亮 + 点选明细） */
function TrendChart({ items, metric, label, picked, onPick, onOpen }) {
  const { t } = useTranslation();
  const [hovered, setHovered] = useState(null);
  const val = (x) => x[metric] ?? 0;
  const fmt = metric === 'cost' ? money : metric === 'requests' ? (n) => t('usage.requests', { n }) : (n) => `${tokens(n)} tokens`;
  const max = Math.max(...items.map(val), 0);
  if (!max) return <p className="small muted">{t(metric === 'cost' ? 'usage.no_cost' : 'usage.no_usage')}</p>;

  const order = [...new Set(items.flatMap((d) => Object.keys(d.agents ?? {})))].sort();
  const mid = items[Math.floor((items.length - 1) / 2)];
  const activeLabel = hovered ?? picked;
  const active = items.find((d) => d.label === activeLabel);
  const sel = items.find((d) => d.label === picked);

  return (
    <div className="ux-chart" aria-label={label}>
      <div className="ux-chart-meta">
        <span className="ux-chart-readout small">
          {active ? (
            <>
              <b>{active.label}</b>
              <span className="muted">
                {' · '}
                {costText(active)} · {tokens(active.tokens)} tokens · {t('usage.requests', { n: active.requests })}
              </span>
            </>
          ) : (
            <span className="muted">{t('usage.chart_hover_hint', { max: fmt(max) })}</span>
          )}
        </span>
        {order.length > 1 && (
          <div className="ux-legend small muted">
            {order.map((a) => (
              <span key={a}>
                <i style={{ background: agentColor(a) }} aria-hidden="true" />
                {agentName(a)}
              </span>
            ))}
          </div>
        )}
      </div>

      <div className="ux-chart-plot">
        <div className="ux-gridlines" aria-hidden="true">
          <span><i>{fmt(max)}</i></span>
          <span><i>{fmt(max / 2)}</i></span>
          <span />
        </div>
        <div
          className={items.length > 60 ? 'ux-bars ux-bars-dense' : 'ux-bars'}
          role="group"
          aria-label={label}
          onMouseLeave={() => setHovered(null)}
        >
          {items.map((d) => {
            const v = val(d);
            const hPct = v > 0 ? Math.max((v / max) * 100, 4) : 0;
            const isSel = d.label === picked;
            const isDim = picked && !isSel;
            return (
              <button
                type="button"
                key={d.label}
                className={`ux-bar-col${isSel ? ' is-selected' : ''}${isDim ? ' is-dim' : ''}`}
                aria-label={`${d.label}: ${fmt(v)}`}
                aria-pressed={isSel}
                onMouseEnter={() => setHovered(d.label)}
                onFocus={() => setHovered(d.label)}
                onBlur={() => setHovered(null)}
                onClick={() => onPick?.(isSel ? null : d.label)}
                onDoubleClick={() => onOpen?.(d)}
              >
                <span className="ux-bar-stack" style={{ height: `${hPct}%` }}>
                  {order.map((a) => {
                    const av = d.agents?.[a];
                    return av && val(av) ? <i key={a} style={{ flexGrow: val(av), background: agentColor(a) }} /> : null;
                  })}
                </span>
              </button>
            );
          })}
        </div>
      </div>

      <div className="ux-axis small muted">
        <span>{items[0]?.short}</span>
        {items.length > 4 && <span>{mid?.short}</span>}
        <span>{items[items.length - 1]?.short}</span>
      </div>

      {sel && (
        <div className="ux-pick-strip" role="status">
          <div className="ux-pick-info">
            <b>{sel.label}</b>
            <span className="small muted">
              {costText(sel)} · {tokens(sel.tokens)} · {t('usage.requests', { n: sel.requests })}
            </span>
            {Object.entries(sel.agents ?? {}).map(([a, av]) => (
              <span key={a} className="ux-pick-chip small">
                <i className="ux-dot" style={{ background: agentColor(a) }} aria-hidden="true" />
                {agentName(a)} {costText(av)}
              </span>
            ))}
          </div>
          {onOpen && sel.date && sel.tokens > 0 && (
            <Button variant="secondary" className="btn-sm" onClick={() => onOpen(sel)}>
              {t('usage.open_day')}
            </Button>
          )}
        </div>
      )}
    </div>
  );
}

function csvCell(v) {
  const s = String(v ?? '');
  return /[",\n]/.test(s) ? `"${s.replaceAll('"', '""')}"` : s;
}

function exportCsv(data, days) {
  const head = ['date', 'hour', 'tool', 'input', 'output', 'cache_read', 'cache_write', 'tokens', 'requests', 'cost_usd', 'output_tokens_per_second', 'priced_requests', 'pricing_coverage', 'time_uncertain_requests', 'model_tokens_per_second', 'tool_share', 'avg_request_ms'];
  const today = data.days[data.days.length - 1]?.date ?? '';
  const buckets = days === 1 ? data.hours.map((h) => [today, h.hour, h]) : data.days.map((d) => [d.date, '', d]);
  const metadata = data.sourceStatus ? [JSON.stringify(data.sourceStatus), data.mirrored, data.uncertain] : [];
  if (metadata.length) head.push('devices', 'mirrored_requests', 'uncertain_requests');
  const lines = [head.join(',')];
  for (const [date, hour, b] of buckets) {
    for (const [a, v] of Object.entries(b.agents ?? {})) {
      lines.push([date, hour, agentName(a), v.input, v.output, v.cache_read, v.cache_write, v.tokens, v.requests, hasCostValue(v) ? v.cost : '', v.output_tps, v.priced_requests ?? '', priceCoverage(v), v.time_uncertain_requests ?? '', v.model_tps ?? '', v.tool_share ?? '', v.avg_req_ms ?? '', ...metadata].map(csvCell).join(','));
    }
  }
  saveExport(new Blob([`\uFEFF${lines.join('\n')}\n`], { type: 'text/csv;charset=utf-8' }), `looklook-usage-${today}-${days}d.csv`);
}

function RankedList({ rows, metric, total, onDrill }) {
  const { t } = useTranslation();
  return (
    <div className="ux-rank-list">
      {rows.map(({ key, label, sub, raw, costTitle, accent }) => {
        const val = metric !== 'cost' || hasCostValue(raw) ? raw[metric] : null;
        const ratio = total && val != null ? Math.min((val / total) * 100, 100) : 0;
        const primary = metric === 'cost' ? costText(raw) : metric === 'tokens' ? tokens(raw.tokens) : raw.requests.toLocaleString();
        const secondary =
          metric === 'cost'
            ? `${tokens(raw.tokens)} · ${t('usage.requests', { n: raw.requests })}`
            : `${costText(raw)} · ${t('usage.requests', { n: raw.requests })}`;

        const inner = (
          <>
            <span className="ux-rank-fill" style={{ width: `${ratio}%`, background: accent || undefined }} aria-hidden="true" />
            <div className="ux-rank-main">
              <div className="ux-rank-title">{label}</div>
              {sub && <div className="ux-rank-sub small muted">{sub}</div>}
            </div>
            <div className="ux-rank-num">
              <strong title={costTitle}>
                {primary}
                {metric === 'cost' && priceCoverage(raw) === 'partial' && <small>{t('usage.partial_short')}</small>}
              </strong>
              <span className="small muted">
                {secondary}
                {total && val != null ? ` · ${pct(val / total)}` : ''}
              </span>
            </div>
            {onDrill && raw.group && <ChevronRight size={15} className="muted ux-rank-arrow" aria-hidden="true" />}
          </>
        );

        return onDrill && raw.group ? (
          <button type="button" key={key} className="ux-rank-row ux-rank-btn" onClick={() => onDrill({ group: raw.group, label })}>
            {inner}
          </button>
        ) : (
          <div key={key} className="ux-rank-row">
            {inner}
          </div>
        );
      })}
    </div>
  );
}

/** 右侧 Bento：工具占比 + 账号速度赛跑 */
function EfficiencyPanel({ data, metric, accountName }) {
  const { t } = useTranslation();
  const [choice, setChoice] = useState('');
  const key = (m) => JSON.stringify([m.agent, m.model]);
  const recent = (m) => m.configs.reduce((last, r) => Math.max(last, r.last_minute), 0);
  const options = (data.models ?? []).filter((m) => m.configs?.length).sort((a, b) => recent(b) - recent(a));
  const current = options.find((m) => key(m) === choice) ?? options[0];

  const agents = useMemo(() => {
    const list = (data.agents ?? []).slice().sort((a, b) => (b[metric] ?? 0) - (a[metric] ?? 0));
    const sum = list.reduce((acc, a) => acc + (a[metric] ?? 0), 0);
    return { list, sum };
  }, [data.agents, metric]);

  const hit = hitRate(data.total);
  const maxSpeed = current
    ? Math.max(...current.configs.map((r) => (Number.isFinite(r.model_tps) ? r.model_tps : Number.isFinite(r.output_tps) ? r.output_tps : 0)), 0)
    : 0;

  return (
    <div className="ux-side-stack">
      {/* 缓存命中率 + 工具分布 */}
      <section className="ux-bento-card">
        <div className="ux-bento-head">
          <span className="inline">
            <Layers size={15} aria-hidden="true" />
            <b>{t('usage.efficiency_title')}</b>
          </span>
        </div>
        <CacheRing rate={hit} cacheRead={data.total.cache_read} />
        {agents.list.length > 0 && (
          <div className="ux-agent-mix">
            <div className="ux-agent-mix-bar" aria-hidden="true">
              {agents.list.map((a) =>
                (a[metric] ?? 0) > 0 ? <i key={a.agent} style={{ flexGrow: a[metric], background: agentColor(a.agent) }} /> : null,
              )}
            </div>
            <div className="ux-agent-mix-list">
              {agents.list.map((a) => (
                <div key={a.agent} className="ux-agent-mix-row small">
                  <span className="inline">
                    <i className="ux-dot" style={{ background: agentColor(a.agent) }} aria-hidden="true" />
                    {agentName(a.agent)}
                  </span>
                  <span className="muted ux-tabular">
                    {metric === 'cost' ? costText(a) : metric === 'tokens' ? tokens(a.tokens) : a.requests.toLocaleString()}
                    {agents.sum > 0 ? ` · ${pct((a[metric] ?? 0) / agents.sum)}` : ''}
                  </span>
                </div>
              ))}
            </div>
          </div>
        )}
      </section>

      {/* 模型输出速度赛跑 */}
      <section className="ux-bento-card">
        <div className="ux-bento-head">
          <span className="inline">
            <Zap size={15} aria-hidden="true" />
            <b>{t('usage.compare')}</b>
          </span>
        </div>
        {!current ? (
          <p className="small muted" style={{ margin: 0 }}>{t('usage.no_timing')}</p>
        ) : (
          <div className="ux-speed-body">
            <Select aria-label={t('usage.col_model')} value={key(current)} onChange={(e) => setChoice(e.target.value)}>
              {options.map((m) => (
                <option key={key(m)} value={key(m)}>
                  {agentName(m.agent)} · {m.model}
                </option>
              ))}
            </Select>
            <div className="ux-speed-list">
              {current.configs.map((r, i) => {
                const split = Number.isFinite(r.model_tps);
                const primary = split ? r.model_tps : r.output_tps;
                const barW = maxSpeed > 0 && Number.isFinite(primary) ? Math.min((primary / maxSpeed) * 100, 100) : 0;
                const meta = [
                  t(`usage.kind_${r.kind || 'unknown'}`),
                  r.timed_turns != null ? `${r.timed_turns} ${t('usage.timed_turns')}` : null,
                  split && Number.isFinite(r.avg_req_ms) ? t('usage.avg_req_time', { s: (r.avg_req_ms / 1000).toFixed(1) }) : null,
                ]
                  .filter(Boolean)
                  .join(' · ');
                return (
                  <div key={i} className="ux-speed-row">
                    <div className="between" style={{ gap: 8 }}>
                      <span className="small ux-speed-name ellipsis">{accountName(r)}</span>
                      <b className="small ux-tabular">
                        {Number.isFinite(primary) ? `${speed(primary)} ${t('usage.speed_unit')}` : '—'}
                      </b>
                    </div>
                    <div className="ux-speed-track" aria-hidden="true">
                      <i style={{ width: `${barW}%` }} />
                    </div>
                    <div className="small muted">{meta}</div>
                  </div>
                );
              })}
            </div>
          </div>
        )}
      </section>
    </div>
  );
}

export default function UsageStatsCard() {
  const { t } = useTranslation();
  const [days, setDays] = useState(7);
  const [view, setView] = useState('projects');
  const [query, setQuery] = useState('');
  const [limit, setLimit] = useState(12);
  const [drill, setDrill] = useState(null);
  const [metric, setMetric] = useState('cost');
  const [day, setDay] = useState(null);
  const [bar, setBar] = useState(null);

  const changeView = (v) => {
    setView(v);
    setDrill(null);
    setQuery('');
    setLimit(12);
  };

  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone || '';
  const tz = -new Date().getTimezoneOffset();
  const q = `days=${days}&tz=${tz}&zone=${encodeURIComponent(zone)}${day ? `&date=${day}` : ''}`;

  const scope = useUsageDevices(q);
  const windowKey = q + scope.key;
  const [loaded, , reload, loading] = useLoad(
    () => loadUsageWindow(windowKey, scope.combined ? scope.fetchReports : () => api.get(`/usage-stats?${q}`)),
    [windowKey],
  );
  const windowState = usageWindowState(loaded, windowKey, loading);
  const { error } = windowState;
  const data = windowState.report ?? (windowState.pending && scope.partial?.key === windowKey ? scope.partial.report : null);
  const pending = windowState.pending && !data;
  const { busy, error: scanErr, run } = useAction();
  const price = useAction();

  const rescan = async () => {
    if (scope.combined) return reload();
    if (await run(() => api.post(`/usage-stats/scan?${q}`, {}))) reload();
  };
  const repricing = async () => {
    const r = await price.run(() => api.post(`/usage-stats/pricing?${q}`, {}));
    if (r) reload();
  };

  const ready = data?.ready;
  const hourly = days === 1 || Boolean(day);
  const pick = (value) => {
    setBar(value);
    setDrill(null);
    setLimit(12);
  };
  const openDay = (d) => {
    pick(null);
    setDay(d.date);
  };

  const canFilter = Array.isArray(data?.sessions_by_requests);
  const scoped = (bar != null && (!hourly || canFilter)) || drill != null;
  const slice = scoped
    ? q + (bar == null ? '' : hourly ? `&hour=${Number(bar.slice(0, 2))}` : `&date=${bar}`) + (drill ? `&group=${drill.group}` : '')
    : null;
  const sliceKey = JSON.stringify([windowKey, slice]);
  const [reply, , retrySlice, waiting] = useLoad(
    () =>
      slice && ready
        ? loadUsageWindow(sliceKey, () =>
            data.sources
              ? mergeUsage(data.sources, {
                  date: !hourly ? bar : null,
                  hour: hourly && bar ? Number(bar.slice(0, 2)) : null,
                  group: drill?.group,
                })
              : api.get(`/usage-stats?${slice}`),
          )
        : Promise.resolve(null),
    [sliceKey, data],
  );
  const detail = usageWindowState(reply, sliceKey, waiting);
  const report = scoped ? detail.report : data;
  const axis = drill ? 'sessions' : view;
  const search = drill ? '' : query;

  const bars = useMemo(() => {
    if (!ready) return [];
    if (days === 1 || day) return (data.hours ?? []).map((h) => ({ ...h, label: `${String(h.hour).padStart(2, '0')}:00`, short: `${h.hour}:00` }));
    return data.days.map((d) => ({ ...d, label: d.date, short: d.date.slice(5) }));
  }, [data, days, day, ready]);

  const effectiveMetric = metric === 'cost' && ready && !hasCostValue(data.total) ? 'tokens' : metric;
  const totalVal = report?.total?.[effectiveMetric] ?? 0;
  const hit = ready ? hitRate(data.total) : null;
  const peak = bars.reduce((best, d) => (d[effectiveMetric] > (best?.[effectiveMetric] ?? 0) ? d : best), null);
  const sessions = report?.ready ? sessionList(report, effectiveMetric) : { rows: [], restricted: false };
  const coverage = ready ? priceCoverage(data.total) : 'unknown';
  const costDelta = ready ? deltaBadge(data.change, 'cost') : null;
  const tokDelta = ready ? deltaBadge(data.change, 'tokens') : null;
  const avgSpeed = ready ? (Number.isFinite(data.total?.model_tps) ? data.total.model_tps : data.total?.output_tps) : null;

  // 自动提炼一句自然语言洞察（纯前端基于真实数据计算）
  const takeaway = useMemo(() => {
    if (!ready || !data.total?.requests) return null;
    const topProj = (data.projects ?? []).slice().sort((a, b) => (b[effectiveMetric] ?? 0) - (a[effectiveMetric] ?? 0))[0];
    const projShare = topProj && data.total[effectiveMetric] > 0 ? pct(topProj[effectiveMetric] / data.total[effectiveMetric]) : null;
    const parts = [];
    if (hit != null && hit >= 0.35) {
      parts.push(t('usage.insight_cache', { p: pct(hit) }));
    }
    if (topProj?.dir && projShare) {
      parts.push(t('usage.insight_top_proj', { name: baseName(topProj.dir), p: projShare }));
    }
    if (!parts.length && peak) {
      parts.push(t('usage.insight_peak', { at: peak.label }));
    }
    return parts.join(' · ');
  }, [ready, data, effectiveMetric, hit, peak, t]);

  const accountName = (a) =>
    a.name || t(a.kind === 'unknown' ? 'usage.account_unknown' : a.kind === 'official' ? 'usage.account_default' : 'usage.account_api');

  const tables = report?.ready && {
    devices: {
      name: t('usage.by_devices'),
      rows: (report.devices || []).map((a) => ({
        key: a.id,
        search: a.name,
        label: a.name,
        sub: hitRate(a) != null ? t('usage.hit', { p: pct(hitRate(a)) }) : null,
        raw: a,
      })),
    },
    agents: {
      name: t('usage.col_tool'),
      rows: (report.agents ?? []).map((a) => ({
        key: a.agent,
        search: agentName(a.agent),
        accent: `color-mix(in srgb, ${agentColor(a.agent)} 12%, transparent)`,
        raw: a,
        label: (
          <span className="usage-name">
            <i className="ux-dot" style={{ background: agentColor(a.agent) }} aria-hidden="true" />
            {agentName(a.agent)}
          </span>
        ),
        sub: [
          t('usage.sessions_count', { n: a.sessions }),
          hitRate(a) != null ? t('usage.hit', { p: pct(hitRate(a)) }) : null,
          Number.isFinite(a.model_tps ?? a.output_tps) ? `${speed(a.model_tps ?? a.output_tps)} ${t('usage.speed_unit')}` : null,
        ]
          .filter(Boolean)
          .join(' · '),
      })),
    },
    accounts: {
      name: t('usage.col_account'),
      rows: (report.accounts ?? []).map((a) => ({
        key: `${a.agent}/${a.account}`,
        search: `${accountName(a)} ${agentName(a.agent)} ${t(`usage.kind_${a.kind || 'official'}`)}`,
        raw: a,
        label: accountName(a),
        sub: [agentName(a.agent), t(`usage.kind_${a.kind || 'official'}`), hitRate(a) != null ? t('usage.hit', { p: pct(hitRate(a)) }) : null]
          .filter(Boolean)
          .join(' · '),
      })),
    },
    models: {
      name: t('usage.col_model'),
      rows: report.models.map((m) => ({
        key: `${m.agent}/${m.model}`,
        search: `${m.model} ${agentName(m.agent)}`,
        raw: m,
        costTitle: m.price_from ? t(m.estimated ? 'usage.price_estimated' : 'usage.price_from', { provider: m.price_from }) : undefined,
        label: (
          <span className="inline" style={{ gap: 6, flexWrap: 'wrap' }}>
            <span className="mono">{m.model}</span>
            {m.estimated && (
              <span className="badge" title={t('usage.price_estimated', { provider: m.price_from })}>
                {t('usage.estimated')}
              </span>
            )}
            {m.fast > 0 && (
              <span className="badge" title={t('usage.fast_hint', { n: m.fast })}>
                {t('usage.fast')}
              </span>
            )}
          </span>
        ),
        sub: [
          agentName(m.agent),
          `${t('usage.col_input')} ${tokens(m.input)}`,
          `${t('usage.col_cache')} ${tokens(m.cache_read + m.cache_write)}`,
          `${t('usage.col_output')} ${tokens(m.output)}`,
        ].join(' · '),
      })),
    },
    projects: {
      name: t('usage.col_project'),
      rows: (report.projects ?? []).map((p) => ({
        key: p.group || p.dir || '-',
        search: p.dir || t('usage.project_unknown'),
        raw: p,
        label: p.dir ? baseName(p.dir) : <span className="muted">{t('usage.project_unknown')}</span>,
        sub: [p.sessions ? t('usage.sessions_count', { n: p.sessions }) : null, hitRate(p) != null ? t('usage.hit', { p: pct(hitRate(p)) }) : null, p.dir || null]
          .filter(Boolean)
          .join(' · '),
      })),
    },
    sessions: {
      name: t('usage.col_session'),
      rows: sessions.rows.map((s, i) => ({
        key: `${s.agent}/${s.id ?? i}`,
        search: [s.title || t('usage.untitled'), s.dir, s.model, agentName(s.agent)].filter(Boolean).join(' '),
        raw: s,
        label: s.title || <span className="muted">{t('usage.untitled')}</span>,
        sub: [agentName(s.agent), baseName(s.dir), s.model, s.last && formatTime(s.last)].filter(Boolean).join(' · '),
      })),
    },
  };

  const tbl = tables?.[axis];
  const ranked = tbl ? metricRank(tbl.rows, effectiveMetric) : [];
  const filtered = ranked.filter((r) => matchesUsage(r, search));
  const labels = { tokens: 'Token', cost: t('usage.col_cost'), requests: t('usage.col_requests') };
  const viewTabs = scope.combined ? ['devices', ...VIEWS] : VIEWS;

  return (
    <div id="usage" className="anchor ux-shell">
      {/* 顶部控制条：无多余嵌套卡片外壳，时间胶囊 + 刷新 */}
      <div className="ux-topbar">
        <div className="ux-topbar-left">
          {day ? (
            <Button
              variant="secondary"
              className="btn-sm"
              icon={ArrowLeft}
              onClick={() => {
                setDay(null);
                pick(null);
              }}
            >
              {t('usage.back_range', { day, n: days })}
            </Button>
          ) : (
            <div className="ux-seg" role="group" aria-label={t('usage.range')}>
              {RANGES.map((n) => (
                <button
                  type="button"
                  key={n}
                  aria-pressed={days === n}
                  onClick={() => {
                    pick(null);
                    setDays(n);
                  }}
                >
                  {n === 1 ? t('usage.today') : t('usage.days', { n })}
                </button>
              ))}
            </div>
          )}
        </div>
        <div className="ux-topbar-right">
          {ready && data.total.requests > 0 && (
            <div className="ux-seg ux-seg-metric" role="group" aria-label={t('usage.metric_switch')}>
              {['cost', 'tokens', 'requests'].map((m) => (
                <button type="button" key={m} aria-pressed={effectiveMetric === m} onClick={() => setMetric(m)}>
                  {labels[m]}
                </button>
              ))}
            </div>
          )}
          <Button
            variant="ghost"
            className="btn-sm"
            icon={RefreshCw}
            busy={busy || (scope.combined && loading)}
            onClick={rescan}
            aria-label={t(scope.combined ? 'usage.retry_report' : 'usage.rescan')}
            title={t('usage.rescan_hint')}
          />
        </div>
      </div>

      <UsageDevices
        state={scope}
        data={data}
        reset={() => {
          pick(null);
          changeView('projects');
        }}
      />

      <ErrorNote error={error ?? scanErr ?? price.error} />
      {error && (
        <Button variant="secondary" icon={RefreshCw} onClick={reload}>
          {t('usage.retry_report')}
        </Button>
      )}
      {pending && <Skeleton height={220} />}
      {data && !ready && <p className="small muted">{t('usage.not_ready')}</p>}
      {ready && !data.total.requests && (
        <div className="ux-empty">
          <Sparkles size={22} className="muted" aria-hidden="true" />
          <p className="muted">{t('usage.no_usage')}</p>
        </div>
      )}

      {ready && data.total.requests > 0 && (
        <>
          {/* Hero 账单与洞察卡 */}
          <section className="ux-hero">
            <div className="ux-hero-grid">
              <div className="ux-hero-lead">
                <div className="ux-hero-kicker small muted">
                  <span>{day ? day : days === 1 ? t('usage.today') : t('usage.days', { n: days })}</span>
                  {costDelta && effectiveMetric === 'cost' && (
                    <span className={`ux-delta ${costDelta.up ? 'up' : 'down'}`}>{costDelta.text}</span>
                  )}
                  {tokDelta && effectiveMetric !== 'cost' && (
                    <span className={`ux-delta ${tokDelta.up ? 'up' : 'down'}`}>{tokDelta.text}</span>
                  )}
                </div>
                <div className="ux-hero-num">
                  {effectiveMetric === 'cost'
                    ? costText(data.total)
                    : effectiveMetric === 'tokens'
                      ? tokens(data.total.tokens)
                      : data.total.requests.toLocaleString()}
                </div>
                {takeaway && (
                  <p className="ux-hero-takeaway small">
                    <Sparkles size={13} aria-hidden="true" />
                    <span>{takeaway}</span>
                  </p>
                )}
              </div>

              {/* 三个精炼指标小砖（保留 .usage-tile b 语义以兼容多设备测试） */}
              <div className="ux-hero-stats">
                <button type="button" className="usage-tile ux-mini-stat" aria-pressed={effectiveMetric === 'cost'} onClick={() => setMetric('cost')}>
                  <span className="small muted">{labels.cost}</span>
                  <b>{costText(data.total)}</b>
                  <span className="small muted">{coverage === 'partial' ? t('usage.partial_short') : t('usage.cost_basis')}</span>
                </button>
                <button type="button" className="usage-tile ux-mini-stat" aria-pressed={effectiveMetric === 'tokens'} onClick={() => setMetric('tokens')}>
                  <span className="small muted">{labels.tokens}</span>
                  <b>{tokens(data.total.tokens)}</b>
                  <span className="small muted">{t('usage.col_output')} {tokens(data.total.output)}</span>
                </button>
                <button type="button" className="usage-tile ux-mini-stat" aria-pressed={effectiveMetric === 'requests'} onClick={() => setMetric('requests')}>
                  <span className="small muted">{labels.requests}</span>
                  <b>{data.total.requests.toLocaleString()}</b>
                  <span className="small muted">
                    {t('usage.sessions_count', { n: data.session_count })}
                    {Number.isFinite(avgSpeed) ? ` · ${speed(avgSpeed)}/s` : ''}
                  </span>
                </button>
              </div>
            </div>

            <TokenRibbon total={data.total} />

            {/* 趋势图内嵌在 Hero 下半区，浑然一体 */}
            <div className="ux-hero-chart-head">
              <span className="small muted">
                {t(hourly ? 'usage.trend_hour' : 'usage.trend_day', { metric: labels[effectiveMetric] })}
              </span>
              {bar ? (
                <Button variant="ghost" className="btn-sm" onClick={() => pick(null)}>
                  {t('usage.clear_time')}
                </Button>
              ) : (
                peak && (
                  <Button variant="ghost" className="btn-sm" onClick={() => pick(peak.label)}>
                    {t('usage.peak', { at: peak.label })}
                  </Button>
                )
              )}
            </div>
            <TrendChart items={bars} metric={effectiveMetric} label={labels[effectiveMetric]} picked={bar} onPick={pick} onOpen={hourly ? undefined : openDay} />
          </section>

          {data.coarse_time_requests > 0 && (
            <p className="small muted">{t('usage.coarse_time', { n: data.coarse_time_requests.toLocaleString() })}</p>
          )}
          {effectiveMetric === 'cost' && coverage !== 'full' && (
            <p className="small muted">{t('usage.coverage_missing')}</p>
          )}

          {/* Bento 双栏：左 消耗去向排行 + 右 效率与速度赛跑 */}
          <div className="ux-bento-grid">
            <section className="ux-bento-card ux-bento-primary">
              <div className="ux-bento-head">
                {drill ? (
                  <Button icon={ArrowLeft} variant="ghost" className="btn-sm" onClick={() => setDrill(null)}>
                    {t(`usage.by_${view}`)}
                  </Button>
                ) : (
                  <div className="ux-view-pills" role="tablist" aria-label={t('usage.by')}>
                    {viewTabs.map((v) => (
                      <button type="button" role="tab" key={v} aria-selected={view === v} onClick={() => changeView(v)}>
                        {t(`usage.by_${v}`)}
                      </button>
                    ))}
                  </div>
                )}
                {scoped && bar && <span className="badge">{bar}</span>}
              </div>

              {drill && <div className="usage-selected">{drill.label}</div>}
              {scoped && detail.pending && <Skeleton height={120} />}
              {scoped && detail.error && (
                <>
                  <ErrorNote error={detail.error} />
                  <Button onClick={retrySlice}>{t('usage.retry_report')}</Button>
                </>
              )}

              {tbl && (
                <>
                  {axis === 'sessions' && report.session_count > tbl.rows.length && (
                    <p className="small muted">{t('usage.sessions_top', { n: tbl.rows.length, total: report.session_count })}</p>
                  )}
                  {!drill && (tbl.rows.length > 6 || query) && (
                    <input
                      className="usage-search"
                      type="search"
                      aria-label={t('usage.find', { group: tbl.name })}
                      placeholder={t('usage.find', { group: tbl.name })}
                      value={query}
                      onChange={(e) => {
                        setQuery(e.target.value);
                        setLimit(12);
                      }}
                    />
                  )}
                  {sessions.restricted && axis === 'sessions' && <p className="small muted">{t('usage.legacy_sessions')}</p>}
                  {filtered.length ? (
                    <RankedList
                      key={`${slice ?? q}:${axis}:${effectiveMetric}`}
                      rows={filtered.slice(0, limit)}
                      metric={effectiveMetric}
                      total={totalVal}
                      onDrill={axis === 'sessions' ? null : setDrill}
                    />
                  ) : (
                    <p className="small muted">{t(search ? 'usage.no_matches' : 'usage.no_usage')}</p>
                  )}
                  {filtered.length > limit && (
                    <Button variant="ghost" className="btn-sm" onClick={() => setLimit((n) => n + 20)}>
                      {t('usage.more_rows', { n: Math.min(20, filtered.length - limit) })}
                    </Button>
                  )}
                </>
              )}
            </section>

            <EfficiencyPanel data={data} metric={effectiveMetric} accountName={accountName} />
          </div>

          {!scope.combined && !scoped && effectiveMetric !== 'requests' && (
            <UsageChange
              today={!day && days === 1}
              change={data.change}
              metric={effectiveMetric}
              onTokens={() => setMetric('tokens')}
              accountName={accountName}
              agentName={agentName}
              format={effectiveMetric === 'cost' ? money : tokens}
              tz={data.comparison_offset ?? tz}
            />
          )}
        </>
      )}

      <details className="usage-more">
        <summary>
          <Gauge size={14} aria-hidden="true" style={{ verticalAlign: '-2px', marginRight: 6 }} />
          {t('usage.more')}
        </summary>
        <div className="usage-controls">
          {report?.ready && (
            <Button variant="ghost" icon={Download} onClick={() => exportCsv(report, day || (bar && scoped) ? 1 : days)} title={t('usage.export_hint')}>
              {t('usage.export')}
            </Button>
          )}
          {!scope.combined && (
            <Button variant="ghost" icon={Tag} busy={price.busy} onClick={repricing} title={t('usage.reprice_hint')}>
              {t('usage.reprice')}
            </Button>
          )}
        </div>
        <p className="muted small">
          {t('usage.browser_zone', { zone: [zone, offset(tz)].filter(Boolean).join(' · ') })}
          {data?.scanned_at ? ` · ${t('usage.scanned_at', { at: formatTime(data.scanned_at) })}` : ''}
        </p>
        <p className="muted small">
          {t('usage.intro')} {t('usage.note')} {t('usage.accounts_note')}
        </p>
        {ready && (
          <p className="muted small">
            {Number.isFinite(data.total.priced_requests)
              ? t('usage.coverage', { n: data.total.priced_requests.toLocaleString(), all: data.total.requests.toLocaleString() })
              : t('usage.coverage_legacy')}
            {!scope.combined && (data.pricing ? t('usage.pricing_at', { at: formatTime(data.pricing.fetched_at) }) : t('usage.pricing_none'))}
            {data.pricing?.claude_code && t('usage.pricing_claude_code')}
          </p>
        )}
      </details>
    </div>
  );
}
