import { saveExport } from '../shared/DownloadManager.jsx';
// Local usage overview, scoped session details and model-specific speed comparisons.
import { useUsageDevices, UsageDevices } from './UsageDevices.jsx';
import { mergeUsage } from '../shared/usageDevices.js';
import Select from '../shared/Select.jsx';
import { ArrowLeft, Download, RefreshCw, Tag } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api } from '../shared/api.js';
import { hasCostValue, loadUsageWindow, matchesUsage, metricRank, priceCoverage, sessionList, usageWindowState } from '../shared/usageInsights.js';
import UsageChange, { offset } from './UsageChange.jsx';
import './UsageInsights.css';
import { formatTime } from '../shared/time.js';
import { Button, Card, ErrorNote, Skeleton, useAction, useLoad } from '../shared/ui.jsx';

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

/** 缓存命中率：读缓存 / 全部输入（不含缓存的输入 + 读缓存 + 写缓存） */
function hitRate(s) {
  const all = (s?.input ?? 0) + (s?.cache_read ?? 0) + (s?.cache_write ?? 0);
  return all ? s.cache_read / all : null;
}

const baseName = (dir) => (dir ? dir.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || dir : '');

/** 柱子：一根一天（或一个小时），按工具叠起来；悬停看明细，点一下（手机上没有悬停）在下面列出这一根的明细，
 *  按天的柱子再点“看这一天”按小时展开 */
function Bars({ items, metric, label, picked, onPick, onOpen }) {
  const { t } = useTranslation();
  const val = (x) => x[metric];
  const fmt = metric === 'cost' ? money : metric === 'requests' ? (n) => t('usage.requests', { n }) : (n) => `${tokens(n)} tokens`;
  const max = Math.max(...items.map(val), 0);
  if (!max) return <p className="small muted">{t(metric === 'cost' ? 'usage.no_cost' : 'usage.no_usage')}</p>;
  const order = [...new Set(items.flatMap((d) => Object.keys(d.agents ?? {})))].sort();
  const tip = (d) =>
    [
      `${d.label} · ${costText(d)} · ${tokens(d.tokens)} tokens · ${t('usage.requests', { n: d.requests })}`,
      ...Object.entries(d.agents ?? {}).map(([a, v]) => `${agentName(a)}: ${costText(v)} · ${tokens(v.tokens)}`),
    ].join('\n');
  const mid = items[Math.floor((items.length - 1) / 2)];
  const sel = items.find((d) => d.label === picked);
  return (
    <div className="usage-chart" aria-label={label}>
      <span className="usage-max small muted">{fmt(max)}</span>
      <div className={items.length > 60 ? "usage-bars usage-dense" : "usage-bars"} role="group" aria-label={label}>
        {items.map((d) => (
          <button
            type="button"
            key={d.label}
            className="usage-bar-hit"
            title={tip(d)}
            aria-label={tip(d)}
            aria-pressed={d.label === picked}
            onClick={() => onPick?.(d.label === picked ? null : d.label)}
            onDoubleClick={() => onOpen?.(d)}
          >
            <span className="usage-bar" style={{ height: `${Math.max((val(d) / max) * 100, val(d) ? 2 : 0)}%` }}>
              {order.map((a) => {
                const v = d.agents?.[a];
                return v && val(v) ? <i key={a} style={{ flexGrow: val(v), background: agentColor(a) }} /> : null;
              })}
            </span>
          </button>
        ))}
      </div>
      <div className="usage-axis small muted">
        <span>{items[0]?.short}</span>
        {items.length > 4 && <span>{mid?.short}</span>}
        <span>{items[items.length - 1]?.short}</span>
      </div>
      {sel && (
        <div className="usage-pick" role="status">
          <b>{sel.label}</b>
          <span>
            {costText(sel)} · {tokens(sel.tokens)} tokens · {t('usage.requests', { n: sel.requests })}
          </span>
          {Object.entries(sel.agents ?? {}).map(([a, v]) => (
            <span key={a} className="small muted">
              <i className="usage-dot" style={{ background: agentColor(a) }} aria-hidden="true" /> {agentName(a)}: {costText(v)} · {tokens(v.tokens)}
            </span>
          ))}
          {onOpen && sel.date && sel.tokens > 0 && (
            <Button variant="ghost" onClick={() => onOpen(sel)}>
              {t('usage.open_day')}
            </Button>
          )}
        </div>
      )}
      {order.length > 1 && (
        <div className="usage-legend small muted">
          {order.map((a) => (
            <span key={a}>
              <i style={{ background: agentColor(a) }} aria-hidden="true" />
              {agentName(a)}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

/** 占比：一根细条 + 百分比 */
function Share({ v, total }) {
  if (!total || v == null) return <span className="small muted">—</span>;
  const p = v / total;
  return (
    <span className="usage-share">
      <span className="usage-share-bar" aria-hidden="true">
        <i style={{ width: `${Math.min(p * 100, 100)}%` }} />
      </span>
      <span className="small muted">{pct(p)}</span>
    </span>
  );
}

function csvCell(v) {
  const s = String(v ?? '');
  return /[",\n]/.test(s) ? `"${s.replaceAll('"', '""')}"` : s;
}

/** 导出：每天（今天是每小时）每个工具一行 */
function exportCsv(data, days) {
  const head = ['date', 'hour', 'tool', 'input', 'output', 'cache_read', 'cache_write', 'tokens', 'requests', 'cost_usd', 'output_tokens_per_second', 'priced_requests', 'pricing_coverage', 'time_uncertain_requests', 'model_tokens_per_second', 'tool_share', 'avg_request_ms'];
  const today = data.days[data.days.length - 1]?.date ?? '';
  const buckets = days === 1 ? data.hours.map((h) => [today, h.hour, h]) : data.days.map((d) => [d.date, '', d]);
  const metadata = data.sourceStatus ? [JSON.stringify(data.sourceStatus),data.mirrored,data.uncertain] : [];
  if (metadata.length) head.push('devices','mirrored_requests','uncertain_requests');
  const lines = [head.join(',')];
  for (const [date, hour, b] of buckets) {
    for (const [a, v] of Object.entries(b.agents ?? {})) {
      lines.push([date, hour, agentName(a), v.input, v.output, v.cache_read, v.cache_write, v.tokens, v.requests, hasCostValue(v) ? v.cost : '', v.output_tps, v.priced_requests ?? '', priceCoverage(v), v.time_uncertain_requests ?? '', v.model_tps ?? '', v.tool_share ?? '', v.avg_req_ms ?? '',...metadata].map(csvCell).join(','));
    }
  }
  saveExport(new Blob([`﻿${lines.join('\n')}\n`], { type: 'text/csv;charset=utf-8' }), `looklook-usage-${today}-${days}d.csv`);
}

function Breakdown({ rows, metric, total, extra = [], onDrill }) {
  const { t } = useTranslation();
  return rows.map(({ key, label, raw, costTitle }) => {
    const content = <>
      <span>{label}</span>
      <Share v={metric !== 'cost' || hasCostValue(raw) ? raw[metric] : null} total={total} />
      <strong title={costTitle}>{metric === 'cost' ? costText(raw) : metric === 'tokens' ? tokens(raw.tokens) : raw.requests.toLocaleString()}
        {metric === 'cost' && priceCoverage(raw) === 'partial' && <small>{t('usage.partial_short')}</small>}
      </strong>
    </>;
    return onDrill && raw.group ? (
      <button type="button" key={key} className="usage-entry" onClick={() => onDrill({ group: raw.group, label })}>{content} ›</button>
    ) : (
      <details key={key} className="usage-record">
        <summary className="usage-entry">{content}<span>⌄</span></summary>
        <div className="small muted">
          {t('usage.requests', { n: raw.requests })} · {tokens(raw.tokens)} Token · {costText(raw)} · {Number.isFinite(raw.model_tps) ? `${speed(raw.model_tps)} ${t('usage.speed_unit')} · ${t('usage.speed_raw', { v: speed(raw.output_tps) })}` : `${speed(raw.output_tps)} ${t('usage.speed_unit')}`}
          {extra.map((c) => <span key={c.head} title={c.title?.(raw)}> · {c.head} {c.cell(raw)}</span>)}
          {raw.dir && <div>{raw.dir}</div>}
        </div>
      </details>
    );
  });
}

function SpeedComparison({ models, accountName }) {
  const { t } = useTranslation();
  const [choice, setChoice] = useState('');
  const key = (m) => JSON.stringify([m.agent, m.model]);
  const recent = (m) => m.configs.reduce((last, r) => Math.max(last, r.last_minute), 0);
  const options = models.filter((m) => m.configs?.length).sort((a, b) => recent(b) - recent(a));
  const current = options.find((m) => key(m) === choice) ?? options[0];
  if (!current) return <p className="small muted">{t('usage.no_timing')}</p>;
  const hasModel = current.configs.some((r) => Number.isFinite(r.model_tps));
  const hasRawOnly = current.configs.some((r) => !Number.isFinite(r.model_tps) && Number.isFinite(r.output_tps));
  return <section className="usage-compare">
    <Select aria-label={t('usage.col_model')} value={key(current)} onChange={(e) => setChoice(e.target.value)}>
      {options.map((m) => <option key={key(m)} value={key(m)}>{agentName(m.agent)} · {m.model}</option>)}
    </Select>
    <div className="usage-rate small muted"><span>{t('usage.by_accounts')}</span><span>{t('usage.speed_unit')}</span><span>{t('usage.timed_turns')}</span></div>
    {current.configs.map((r, i) => {
      const split = Number.isFinite(r.model_tps);
      const primary = split ? r.model_tps : r.output_tps;
      const partial = split && Number.isFinite(r.timed_turns) && Number.isFinite(r.model_turns) && r.model_turns < r.timed_turns;
      const meta = [
        t(`usage.kind_${r.kind || 'unknown'}`),
        split && Number.isFinite(r.tool_share) ? t('usage.tool_share', { p: pct(r.tool_share) }) : null,
        split && Number.isFinite(r.avg_req_ms) ? t('usage.avg_req_time', { s: (r.avg_req_ms / 1000).toFixed(1) }) : null,
        partial ? t('usage.model_turns_sub', { m: r.model_turns, n: r.timed_turns }) : null,
      ].filter(Boolean).join(' · ');
      return <div key={i} className="usage-rate">
        <span>{accountName(r)}<small className="muted">{meta}</small></span>
        <b>
          {Number.isFinite(primary) ? speed(primary) : t('usage.no_timing')}
          {split && Number.isFinite(r.output_tps) && <small className="muted">{t('usage.speed_raw', { v: speed(r.output_tps) })}</small>}
          {!split && Number.isFinite(r.output_tps) && <small className="muted">{t('usage.speed_incl_tools')}</small>}
        </b>
        <span>{r.timed_turns ?? '—'}{r.timed_turns === 1 && <small className="muted">{t('usage.single_turn')}</small>}</span>
      </div>;
    })}
    <p className="small muted">
      {hasModel ? t('usage.speed_hint_model') : t('usage.speed_hint')}
      {hasModel && hasRawOnly ? ` ${t('usage.speed_hint_mixed')}` : ''}
      {current.configs.some((r) => r.timed_turns == null) ? ` ${t('usage.timing_note')}` : ''}
    </p>
  </section>;
}

export default function UsageStatsCard() {
  const { t } = useTranslation();
  const [days, setDays] = useState(1);
  const [view, setView] = useState('projects');
  const [query, setQuery] = useState('');
  const [limit, setLimit] = useState(20);
  const [drill, setDrill] = useState(null);
  const changeView = (v) => { setView(v); setQuery(''); setLimit(20); };
  const [metric, setMetric] = useState('tokens');
  // 点开的那一天（按小时看，明细也只算这一天）、图上选中的那根柱子
  const [day, setDay] = useState(null);
  const [page, setPage] = useState('overview');
  const [bar, setBar] = useState(null);
  // 按界面所在时区分天
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone || '';
  const tz = -new Date().getTimezoneOffset();
  const q = `days=${days}&tz=${tz}&zone=${encodeURIComponent(zone)}${day ? `&date=${day}` : ''}`;
  // A response (including a failure) from one window never describes another.
  const scope = useUsageDevices(q);
  const windowKey = q + scope.key;
  const [loaded, , reload, loading] = useLoad(() => loadUsageWindow(windowKey, scope.combined ? scope.fetchReports : () => api.get(`/usage-stats?${q}`)), [windowKey]);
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
  // 新模型的价格没跟上：马上重新取价格（models.dev、本机 Claude Code 自带的价格表）
  const repricing = async () => {
    const r = await price.run(() => api.post(`/usage-stats/pricing?${q}`, {}));
    if (r) reload();
  };
  const ready = data?.ready;
  const hourly = days === 1 || Boolean(day);
  const pick = (value) => { setBar(value); setDrill(null); setLimit(20); };
  const openDay = (d) => { pick(null); setDay(d.date); };
  // Keep the full trend visible while fetching the selected slice independently.
  const canFilter = Array.isArray(data?.sessions_by_requests);
  const scoped = page === 'overview' && ((bar != null && (!hourly || canFilter)) || drill != null);
  const slice = scoped ? q + (bar == null ? '' : hourly ? `&hour=${Number(bar.slice(0, 2))}` : `&date=${bar}`)
    + (drill ? `&group=${drill.group}` : '') : null;
  const sliceKey = JSON.stringify([windowKey, slice]);
  const [reply, , retrySlice, waiting] = useLoad(() => slice && ready
    ? loadUsageWindow(sliceKey, () => data.sources ? mergeUsage(data.sources, {
      date:!hourly ? bar : null, hour:hourly && bar ? Number(bar.slice(0,2)) : null, group:drill?.group,
    }) : api.get(`/usage-stats?${slice}`)) : Promise.resolve(null), [sliceKey, data]);
  const detail = usageWindowState(reply, sliceKey, waiting);
  const report = scoped ? detail.report : data;
  const axis = drill ? 'sessions' : view;
  const search = drill ? '' : query;

  const bars = useMemo(() => {
    if (!ready) return [];
    if (days === 1 || day) return (data.hours ?? []).map((h) => ({ ...h, label: `${String(h.hour).padStart(2, '0')}:00`, short: `${h.hour}:00` }));
    return data.days.map((d) => ({ ...d, label: d.date, short: d.date.slice(5) }));
  }, [data, days, day, ready]);

  const totalVal = report?.total?.[metric] ?? 0;
  const hit = ready ? hitRate(data.total) : null;
  const peak = bars.reduce((best, d) => d[metric] > (best?.[metric] ?? 0) ? d : best, null);
  const sessions = report?.ready ? sessionList(report, metric) : { rows: [], restricted: false };
  const coverage = ready ? priceCoverage(data.total) : 'unknown';
  const accountName = (a) => a.name || t(a.kind === 'unknown' ? 'usage.account_unknown' : a.kind === 'official' ? 'usage.account_default' : 'usage.account_api');
  const tables = report?.ready && {
    devices: {
      name:t('usage.by_devices'),
      rows:(report.devices || []).map(a=>({key:a.id,search:a.name,label:a.name,raw:a})),
    },
    agents: {
      name: t('usage.col_tool'),
      extra: [
        { head: t('usage.col_sessions'), cell: (r) => r.sessions },
        { head: t('usage.col_hit'), cell: (r) => (hitRate(r) == null ? '—' : pct(hitRate(r))) },
      ],
      rows: (report.agents ?? []).map((a) => ({
        key: a.agent, search: agentName(a.agent),
        raw: a,
        label: (
          <span className="usage-name">
            <i className="usage-dot" style={{ background: agentColor(a.agent) }} aria-hidden="true" />
            {agentName(a.agent)}
          </span>
        ),
      })),
    },
    accounts: {
      name: t('usage.col_account'),
      rows: (report.accounts ?? []).map((a) => ({
        key: `${a.agent}/${a.account}`, search: `${accountName(a)} ${agentName(a.agent)} ${t(`usage.kind_${a.kind || 'official'}`)}`,
        raw: a,
        label: (
          <>
            {accountName(a)}
            <span className="muted">
              {' · '}
              {agentName(a.agent)} · {t(`usage.kind_${a.kind || 'official'}`)}
            </span>
          </>
        ),
      })),
    },
    models: {
      name: t('usage.col_model'),
      extra: [
        { head: t('usage.col_input'), cell: (m) => tokens(m.input) },
        { head: t('usage.col_cache'), cell: (m) => tokens(m.cache_read + m.cache_write), title: (m) => t('usage.cache_hint', { read: tokens(m.cache_read), write: tokens(m.cache_write) }) },
        { head: t('usage.col_output'), cell: (m) => tokens(m.output) },
      ],
      rows: report.models.map((m) => ({
        key: `${m.agent}/${m.model}`, search: `${m.model} ${agentName(m.agent)}`,
        raw: m,
        costTitle: m.price_from ? t(m.estimated ? 'usage.price_estimated' : 'usage.price_from', { provider: m.price_from }) : undefined,
        label: (
          <>
            <span className="mono">{m.model}</span>
            <span className="muted"> · {agentName(m.agent)}</span>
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
          </>
        ),
      })),
    },
    projects: {
      name: t('usage.col_project'),
      extra: [{ head: t('usage.col_sessions'), cell: (p) => p.sessions }],
      rows: (report.projects ?? []).map((p) => ({
        key: p.group || p.dir || '-', search: p.dir || t('usage.project_unknown'),
        raw: p,
        label: p.dir ? (
          <span className="usage-proj" title={p.dir}>
            <span>{baseName(p.dir)}</span>
            <span className="muted mono usage-path ellipsis">{p.dir}</span>
          </span>
        ) : (
          <span className="muted">{t('usage.project_unknown')}</span>
        ),
      })),
    },
    sessions: {
      name: t('usage.col_session'),
      rows: sessions.rows.map((s, i) => ({
        key: `${s.agent}/${s.id ?? i}`, search: [s.title || t('usage.untitled'), s.dir, s.model, agentName(s.agent)].filter(Boolean).join(' '),
        raw: s,
        label: (
          <span className="usage-sess">
            <span className="ellipsis">{s.title || <span className="muted">{t('usage.untitled')}</span>}</span>
            <span className="small muted ellipsis">
              {[agentName(s.agent), baseName(s.dir), s.model, s.last && formatTime(s.last)].filter(Boolean).join(' · ')}
            </span>
          </span>
        ),
      })),
    },
  };
  const tbl = tables?.[axis];
  const ranked = tbl ? metricRank(tbl.rows, metric) : [];
  const filtered = ranked.filter((r) => matchesUsage(r, search));
  const labels = { tokens: 'Token', cost: t('usage.col_cost'), requests: t('usage.col_requests') };
  return (
    <div id="usage" className="anchor">
      <Card title={t('usage.title')} actions={<>
        {day ? <Button variant="secondary" icon={ArrowLeft} onClick={() => { setDay(null); pick(null); }}>
          {t('usage.back_range', { day, n: days })}
        </Button> : <Select aria-label={t('usage.range')} value={days} onChange={(e) => { pick(null); setDays(Number(e.target.value)); }}>
          {RANGES.map((n) => <option key={n} value={n}>{n === 1 ? t('usage.today') : t('usage.days', { n })}</option>)}
        </Select>}
        <Button variant="ghost" icon={RefreshCw} busy={busy || (scope.combined && loading)} onClick={rescan} title={t('usage.rescan_hint')}>{t(scope.combined ? 'usage.retry_report' : 'usage.rescan')}</Button>
      </>}>
        <UsageDevices state={scope} data={data} reset={()=>{pick(null);changeView('projects');}} />
        <div className="usage-controls small muted">
          <span>{t('usage.browser_zone', { zone: [zone, offset(tz)].filter(Boolean).join(' · ') })}</span>
          {data?.scanned_at && <span>{t('usage.scanned_at', { at: formatTime(data.scanned_at) })}</span>}
        </div>
        <nav className="usage-tabs">
          {['overview', 'compare'].map((v) => <button type="button" key={v} aria-pressed={page === v} onClick={() => setPage(v)}>{t(`usage.${v}`)}</button>)}
        </nav>
        <ErrorNote error={error ?? scanErr ?? price.error} />
        {error && <Button variant="secondary" icon={RefreshCw} onClick={reload}>{t('usage.retry_report')}</Button>}
        {pending && <Skeleton height={160} />}
        {data && !ready && <p className="small muted">{t('usage.not_ready')}</p>}
        {ready && !data.total.requests && <p className="muted">{t('usage.no_usage')}</p>}
        {ready && data.total.requests > 0 && (page === 'compare' ? <SpeedComparison models={data.models} accountName={accountName} /> : <>
          <div className="usage-tiles">
            {[
              ['tokens', tokens(data.total.tokens), hit == null ? null : t('usage.hit', { p: pct(hit) })],
              ['cost', costText(data.total), coverage === 'partial' ? t('usage.partial_short') : t('usage.cost_basis')],
              ['requests', data.total.requests.toLocaleString(), t('usage.sessions_count', { n: data.session_count })],
            ].map(([key, value, hint]) => <button type="button" key={key} className="usage-tile" aria-pressed={metric === key} onClick={() => setMetric(key)}>
              <span className="small">{labels[key]}</span><b>{value}</b><span className="small muted">{hint}</span>
            </button>)}
          </div>
          {data.coarse_time_requests > 0 && <p className="small muted">{t('usage.coarse_time', { n: data.coarse_time_requests.toLocaleString() })}</p>}
          {metric === 'cost' && coverage !== 'full' && <p className="small muted">{t('usage.coverage_missing')}</p>}
          <div className="usage-controls">
            <b>{t(hourly ? 'usage.trend_hour' : 'usage.trend_day', { metric: labels[metric] })}</b>
            {bar ? <Button variant="ghost" onClick={() => pick(null)}>{t('usage.clear_time')}</Button>
              : peak && <Button variant="ghost" onClick={() => pick(peak.label)}>{t('usage.peak', { at: peak.label })}</Button>}
          </div>
          <Bars items={bars} metric={metric} label={labels[metric]} picked={bar} onPick={pick} onOpen={hourly ? undefined : openDay} />
          <div className="usage-controls">
            {drill ? <Button icon={ArrowLeft} variant="ghost" onClick={() => setDrill(null)}>{t(`usage.by_${view}`)}</Button>
              : <Select aria-label={t('usage.by')} value={view} onChange={(e) => changeView(e.target.value)}>
                {(scope.combined ? ['devices',...VIEWS] : VIEWS).map((v) => <option key={v} value={v}>{t(`usage.by_${v}`)}</option>)}
              </Select>}
            <span className="small muted">{scoped && bar && bar + ' · '}{t(`usage.by_${axis}`)} · {labels[metric]}</span>
          </div>
          {drill && <div className="usage-selected">{drill.label}</div>}
          {scoped && detail.pending && <Skeleton height={100} />}
          {scoped && detail.error && <><ErrorNote error={detail.error} /><Button onClick={retrySlice}>{t('usage.retry_report')}</Button></>}
          {tbl && <>
            {axis === 'sessions' && report.session_count > tbl.rows.length && <p className="small muted">{t('usage.sessions_top', { n: tbl.rows.length, total: report.session_count })}</p>}
            {!drill && (tbl.rows.length > 6 || query) && <input className="usage-search" type="search" aria-label={t('usage.find', { group: tbl.name })} placeholder={t('usage.find', { group: tbl.name })} value={query} onChange={(e) => { setQuery(e.target.value); setLimit(20); }} />}
            {sessions.restricted && axis === 'sessions' && <p className="small muted">{t('usage.legacy_sessions')}</p>}
            {filtered.length ? <Breakdown key={`${slice ?? q}:${axis}:${metric}`} rows={filtered.slice(0, limit)} metric={metric} total={totalVal} extra={tbl.extra} onDrill={axis === 'sessions' ? null : setDrill} />
              : <p className="small muted">{t(search ? 'usage.no_matches' : 'usage.no_usage')}</p>}
            {filtered.length > limit && <Button variant="ghost" onClick={() => setLimit((n) => n + 20)}>{t('usage.more_rows', { n: Math.min(20, filtered.length - limit) })}</Button>}
          </>}
          {!scope.combined && !scoped && metric !== 'requests' && <UsageChange today={!day && days === 1} change={data.change} metric={metric} onTokens={() => setMetric('tokens')} accountName={accountName} agentName={agentName} format={metric === 'cost' ? money : tokens} tz={data.comparison_offset ?? tz} />}
        </>)}
        <details className="usage-more">
          <summary>{t('usage.more')}</summary>
          <div className="usage-controls">
            {report?.ready && page === 'overview' && <Button variant="ghost" icon={Download} onClick={() => exportCsv(report, day || (bar && scoped) ? 1 : days)} title={t('usage.export_hint')}>{t('usage.export')}</Button>}
            {!scope.combined && <Button variant="ghost" icon={Tag} busy={price.busy} onClick={repricing} title={t('usage.reprice_hint')}>{t('usage.reprice')}</Button>}
          </div>
          <p className="muted small">{t('usage.intro')} {t('usage.note')} {t('usage.accounts_note')}</p>
          {ready && <p className="muted small">
            {Number.isFinite(data.total.priced_requests) ? t('usage.coverage', { n: data.total.priced_requests.toLocaleString(), all: data.total.requests.toLocaleString() }) : t('usage.coverage_legacy')}
            {!scope.combined && (data.pricing ? t('usage.pricing_at', { at: formatTime(data.pricing.fetched_at) }) : t('usage.pricing_none'))}
            {data.pricing?.claude_code && t('usage.pricing_claude_code')}
          </p>}
        </details>
      </Card>
    </div>
  );
}
