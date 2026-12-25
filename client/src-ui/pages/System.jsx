// 系统监控（移植自 Statbeam）：CPU、内存、磁盘、网络实时指标与 30 天本地 SQLite 历史趋势。
import {
  ArrowDown,
  ArrowDownUp,
  ArrowUp,
  ArrowUpRight,
  ChevronRight,
  CircleHelp,
  Clock3,
  Cpu,
  Database,
  Download,
  Expand,
  HardDrive,
  MemoryStick,
  Pause,
  Play,
  Server,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import unitImg from '../assets/statbeam-unit.webp';
import { useStatus, webUrl } from '../App.jsx';
import { api } from '../shared/api.js';
import { DeviceSwitcher, useDevices } from '../shared/devices.jsx';
import { ResourceGuardian } from '../shared/ResourceGuardian.jsx';
import { EgressIpCard } from '../shared/GlobalMonitor.jsx';
import {
  buildCsv,
  buildLinePath,
  clamp,
  classifyMetricsResponse,
  compactRate,
  computeSummary,
  fmtAmount,
  fmtPct,
  fmtRate,
  fmtTime,
  fmtUptimeZh,
  METRICS,
  nearestIndex,
  niceCeiling,
  RANGES,
  round1,
  splitChunks,
  splitValue,
  sumFields,
} from '../shared/statbeam.js';
import { ErrorNote, Skeleton } from '../shared/ui.jsx';
import './System.css';

const POLL_MS = 5000;
const WARMING_POLL_MS = 1000;
const CARD_KEYS = ['cpu', 'mem', 'disk', 'net'];
// 内存缓存最近一次查询到的各设备监控快照：重新进入系统页时立即渲染，不等本次网络请求返回
const metricsCache = new Map();
const CARD_ICONS = {
  cpu: Cpu,
  mem: MemoryStick,
  disk: HardDrive,
  net: ArrowDownUp,
};

function Sparkline({ metricKey, data }) {
  const ref = useRef(null);
  const [size, setSize] = useState({ w: 0, h: 0 });

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return undefined;
    const measure = () => {
      const w = el.clientWidth;
      const h = el.clientHeight;
      if (w > 0 && h > 0) setSize((prev) => (prev.w === w && prev.h === h ? prev : { w, h }));
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const content = useMemo(() => {
    const series = data?.series;
    if (!series?.length || size.w < 1 || size.h < 1) return null;
    const { fields } = METRICS[metricKey];
    const value = (row) => sumFields(row, fields);
    const samples = series.map(value);
    const max = Math.max(...samples);
    const min = Math.min(...samples);
    const range = Math.max(max - min, fields.length > 1 ? 1 : 0.5);
    const start = series[0][0];
    const end = series[series.length - 1][0];
    const spanX = Math.max(data.step || 5, end - start);
    const x = (row) => size.w - ((end - row[0]) / spanX) * size.w;
    const y = (v) => size.h - 6 - ((v - min) / range) * (size.h - 11);
    const chunks = splitChunks(series, data.step || 5, value, x, y);
    const lastChunk = chunks[chunks.length - 1];
    const last = lastChunk[lastChunk.length - 1];
    const gradId = `sb-tiny-${metricKey}`;
    return { chunks, last, gradId };
  }, [data, metricKey, size.w, size.h]);

  return (
    <svg
      ref={ref}
      className="sb-spark"
      aria-hidden="true"
      viewBox={size.w > 0 && size.h > 0 ? `0 0 ${size.w} ${size.h}` : undefined}
      preserveAspectRatio="none"
    >
      {content && (
        <>
          <defs>
            <linearGradient id={content.gradId} x2="0" y2="1">
              <stop stopColor="currentColor" stopOpacity="0.24" />
              <stop offset="1" stopColor="currentColor" stopOpacity="0.015" />
            </linearGradient>
          </defs>
          {content.chunks.map((chunk, idx) => {
            if (chunk.length === 1) {
              return <circle key={idx} cx={chunk[0][0]} cy={chunk[0][1]} r="2" fill="currentColor" />;
            }
            const d = buildLinePath(chunk);
            const firstX = chunk[0][0];
            const lastX = chunk[chunk.length - 1][0];
            return (
              <g key={idx}>
                <path fill={`url(#${content.gradId})`} d={`${d} L${lastX},${size.h} H${firstX}Z`} />
                <path stroke="currentColor" strokeWidth="1.65" fill="none" d={d} strokeLinecap="round" strokeLinejoin="round" />
              </g>
            );
          })}
          <circle cx={content.last[0]} cy={content.last[1]} r="2.4" fill="currentColor" stroke="var(--sb-paper)" strokeWidth="1.2" />
        </>
      )}
    </svg>
  );
}

function TrendPanel({
  data,
  metricKey,
  span,
  expanded,
  onToggleExpand,
  onSelectMetric,
  onSelectSpan,
  t,
}) {
  const chartRef = useRef(null);
  const hintRef = useRef(null);
  const touchRef = useRef(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [hoverIdx, setHoverIdx] = useState(null);

  const spec = METRICS[metricKey];
  const dual = spec.fields.length === 2;
  const fmt = dual ? fmtRate : fmtPct;
  const isDisk = metricKey === 'disk' || metricKey === 'io';

  const seriesNames = useMemo(() => {
    if (metricKey === 'cpu') return [t('system.sb_cpu_name')];
    if (metricKey === 'mem') return [t('system.sb_mem_name')];
    if (metricKey === 'disk') return [t('system.sb_disk_root_rate')];
    if (metricKey === 'net') return [t('system.sb_rx'), t('system.sb_tx')];
    return [t('system.sb_read'), t('system.sb_write')];
  }, [metricKey, t]);

  const title = useMemo(() => {
    const map = {
      cpu: t('system.sb_cpu_trend'),
      mem: t('system.sb_mem_trend'),
      disk: t('system.sb_disk_trend'),
      net: t('system.sb_net_trend'),
      io: t('system.sb_io_trend'),
    };
    return map[metricKey];
  }, [metricKey, t]);

  useEffect(() => {
    setHoverIdx(null);
  }, [metricKey, span]);

  useLayoutEffect(() => {
    const el = chartRef.current;
    if (!el) return undefined;
    const measure = () => {
      const w = el.clientWidth;
      const h = el.clientHeight;
      if (w > 0 && h > 0) setSize((prev) => (prev.w === w && prev.h === h ? prev : { w, h }));
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [expanded]);

  const { mean, peak } = useMemo(() => computeSummary(data, metricKey), [data, metricKey]);
  const meanText = fmt(mean);
  const peakText = fmt(peak);

  const geom = useMemo(() => {
    const series = data?.series;
    if (!series?.length || size.w < 1 || size.h < 1) return null;
    const { step, latest, first, interval } = data;
    const compact = size.w < 490;
    const top = 10;
    const bottom = size.h - 28;
    const right = size.w - (compact ? 6 : 18);

    const major = Math.max(0, ...series.flatMap((r) => spec.fields.map((f) => r[f] || 0)));
    const speedUnit = dual ? clamp(major > 0 ? Math.floor(Math.log(major) / Math.log(1024)) : 0, 0, 5) : 0;
    const factor = 1024 ** speedUnit;
    const ceiling = dual
      ? factor * 4 * niceCeiling(Math.max(0.25, (major * 1.06) / (4 * factor)))
      : [1, 2, 4, 10, 20, 40, 60, 80, 100].find((v) => v >= major * 1.12) || 100;
    const suffix = dual ? `${['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'][speedUnit]}/s` : '%';
    const yLabel = (n) => `${Number((n / factor).toFixed(2))}${dual ? ' ' : ''}${suffix}`;
    const yLabels = Array.from({ length: 5 }, (_, i) => yLabel(ceiling * (1 - i / 4)));
    const axisSize = 11.2;
    const left = Math.ceil(Math.max(...yLabels.map((s) => s.length)) * axisSize * 0.62) + 10;

    const end = latest.ts;
    const start = Math.min(end - step, Math.max(end - span, first));
    const duration = Math.max(1, end - start);
    const offset = step === interval ? 0 : step / 2;

    const x = (r) => left + (right - left) * clamp((r[0] + offset - start) / duration, 0, 1);
    const y = (v) => bottom - ((bottom - top) * v) / ceiling;

    const axisTime = duration >= 604800 ? 'date' : duration >= 86400 ? 'short' : duration < 480 ? 'seconds' : 'clock';
    const room = Math.max(2, Math.floor((right - left) / (axisTime === 'short' ? 130 : axisTime === 'seconds' ? 90 : 68)));
    const ideal = { 900: 5, 3600: 6, 21600: 6, 86400: 6, 604800: 7, 2592000: 6 }[span] || 5;
    const labelSpace = ({ short: 11, clock: 5, seconds: 8, date: 5 }[axisTime]) * axisSize * 0.62;
    const ticks =
      right - left < 3 * labelSpace + 18
        ? 1
        : Math.min(room, span === 900 && room < 5 ? 3 : ideal, Math.max(2, Math.floor(duration / Math.max(1, step))));

    const xTicks = [];
    for (let i = 0; i <= ticks; i += 1) {
      const stamp = start + (duration * i) / ticks;
      xTicks.push({
        x: round1(left + (i / ticks) * (right - left)),
        anchor: i === 0 ? 'start' : i === ticks ? 'end' : 'middle',
        text: fmtTime(stamp, axisTime),
      });
    }

    const colors = ['var(--sb-accent)', 'var(--sb-alt)'];
    const curves = spec.fields.map((field, idx) => {
      const chunks = splitChunks(series, step, (r) => r[field] || 0, x, y);
      const lastChunk = chunks[chunks.length - 1];
      const last = lastChunk[lastChunk.length - 1];
      return {
        id: `sb-curve-${expanded ? 'big' : 'main'}-${metricKey}-${idx}`,
        color: colors[idx],
        chunks,
        last,
      };
    });

    return { left, right, top, bottom, yLabels, xTicks, curves, colors, x, y, start, end, offset };
  }, [data, size.w, size.h, spec.fields, dual, span, metricKey, expanded]);

  const inspectClientX = useCallback(
    (clientX) => {
      if (!geom || !chartRef.current || !data?.series?.length) return;
      const rect = chartRef.current.getBoundingClientRect();
      const px = clientX - rect.left;
      const ts =
        geom.start +
        (geom.end - geom.start) * clamp((px - geom.left) / Math.max(1, geom.right - geom.left), 0, 1) -
        geom.offset;
      const idx = nearestIndex(data.series, ts);
      if (idx >= 0) setHoverIdx(idx);
    },
    [geom, data],
  );

  const onPointerDown = (e) => {
    if (e.pointerType === 'mouse') {
      inspectClientX(e.clientX);
      return;
    }
    if (!e.isPrimary) {
      touchRef.current = null;
      setHoverIdx(null);
      return;
    }
    touchRef.current = { id: e.pointerId, x: e.clientX, y: e.clientY, scrub: false };
    chartRef.current?.setPointerCapture?.(e.pointerId);
  };

  const onPointerMove = (e) => {
    if (e.pointerType === 'mouse') {
      inspectClientX(e.clientX);
      return;
    }
    const touch = touchRef.current;
    if (!touch || touch.id !== e.pointerId) return;
    const dx = Math.abs(e.clientX - touch.x);
    const dy = Math.abs(e.clientY - touch.y);
    if (!touch.scrub && (dx < 5 || dx <= dy)) return;
    touch.scrub = true;
    inspectClientX(e.clientX);
  };

  const onPointerUp = (e) => {
    const touch = touchRef.current;
    if (touch && touch.id === e.pointerId) {
      if (touch.scrub || Math.abs(e.clientY - touch.y) < 8) inspectClientX(e.clientX);
      touchRef.current = null;
    }
  };

  const onKeyDown = (e) => {
    const len = data?.series?.length || 0;
    if (!len) return;
    if (e.key === 'Escape') {
      setHoverIdx(null);
      return;
    }
    const last = len - 1;
    const cur = hoverIdx == null ? last : clamp(hoverIdx, 0, last);
    const next = { ArrowLeft: cur - 1, ArrowRight: cur + 1, Home: 0, End: last }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    setHoverIdx(clamp(next, 0, last));
  };

  const hoveredRow = hoverIdx != null && data?.series?.[hoverIdx] ? data.series[hoverIdx] : null;
  const hoverX = hoveredRow && geom ? round1(geom.x(hoveredRow)) : null;
  const hoverStart = hoveredRow ? Math.max(hoveredRow[0], data.first, data.latest.ts - data.span) : 0;
  const hintLeft = useMemo(() => {
    if (hoverX == null || !size.w) return 0;
    const w = hintRef.current?.offsetWidth || 156;
    return clamp(hoverX + w + 16 > size.w ? hoverX - w - 14 : hoverX + 14, 0, Math.max(0, size.w - w));
  }, [hoverX, size.w]);

  const unitLabel =
    data.step < 60
      ? t('system.sb_step_sec', { n: data.step })
      : t('system.sb_step_min', { n: Math.round(data.step / 60) });
  const isShort = data.latest.ts - data.first < data.span - data.step;
  const coverage = isShort
    ? `${fmtTime(data.first, data.latest.ts - data.first < 86400 ? 'clock' : 'short')} ${t('system.sb_since')} · `
    : '';
  const liveDualRates =
    metricKey === 'io'
      ? [data.latest.read_bps, data.latest.write_bps]
      : [data.latest.rx_bps, data.latest.tx_bps];

  return (
    <div className="sb-panel sb-trend" data-key={spec.colorKey}>
      <div className="sb-trend-head sb-row">
        <h2>{title}</h2>
        {isDisk && (
          <div className="sb-modes" role="group" aria-label={t('system.sb_disk_modes')}>
            <button type="button" aria-pressed={metricKey === 'disk'} onClick={() => onSelectMetric('disk')}>
              {t('system.sb_disk_cap')}
            </button>
            <button type="button" aria-pressed={metricKey === 'io'} onClick={() => onSelectMetric('io')}>
              {t('system.sb_disk_io')}
            </button>
          </div>
        )}
        <div className="sb-stats sb-row" title={dual ? t('system.sb_peak_dual_tip') : t('system.sb_peak_tip')}>
          <span>
            {t('system.sb_avg')}
            <b>{meanText}</b>
          </span>
          <span>
            {t('system.sb_peak')}
            <b>{peakText}</b>
          </span>
        </div>
        <button
          type="button"
          className="sb-icon-btn"
          aria-label={expanded ? t('system.sb_close_expand') : t('system.sb_expand')}
          title={expanded ? t('system.sb_close_expand') : t('system.sb_expand')}
          onClick={onToggleExpand}
        >
          {expanded ? <X size={17} /> : <Expand size={17} />}
        </button>
      </div>

      {/* 移动端时段选择 */}
      {!expanded && (
        <div className="sb-trend-range-mobile">
          <div className="sb-range" role="group" aria-label={t('system.range')}>
            {RANGES.map((r) => (
              <button
                key={r.span}
                type="button"
                aria-pressed={span === r.span}
                onClick={() => onSelectSpan(r.span)}
              >
                <span className="sb-range-short">{t(`system.sb_range_short_${r.key}`)}</span>
                <span className="sb-range-full">{t(`system.sb_range_${r.key}`)}</span>
              </button>
            ))}
          </div>
        </div>
      )}

      {/* 移动端读数条 */}
      <div className="sb-readout" data-active={Boolean(hoveredRow)}>
        {hoveredRow ? (
          <>
            <time>{fmtTime(hoverStart, data.step === 5 ? 'seconds' : 'short')}</time>
            {spec.fields.map((f, i) => (
              <span key={f}>
                {seriesNames[i]}
                <b>{fmt(hoveredRow[f])}</b>
              </span>
            ))}
          </>
        ) : (
          <>
            <span>
              {t('system.sb_avg')}
              <b>{meanText}</b>
            </span>
            <span>
              {t('system.sb_peak')}
              <b>{peakText}</b>
            </span>
          </>
        )}
      </div>

      <div
        ref={chartRef}
        className="sb-chart"
        tabIndex={0}
        role="group"
        aria-label={`${title} ${t('system.sb_avg')} ${meanText}, ${t('system.sb_peak')} ${peakText}`}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={() => {
          touchRef.current = null;
          setHoverIdx(null);
        }}
        onPointerLeave={(e) => {
          if (e.pointerType !== 'touch') setHoverIdx(null);
        }}
        onBlur={() => setHoverIdx(null)}
        onKeyDown={onKeyDown}
      >
        <svg
          className="sb-plot"
          aria-hidden="true"
          viewBox={size.w > 0 && size.h > 0 ? `0 0 ${size.w} ${size.h}` : undefined}
          preserveAspectRatio="none"
        >
          {geom && (
            <>
              {geom.yLabels.map((lbl, i) => {
                const yy = round1(geom.top + (i / 4) * (geom.bottom - geom.top));
                return (
                  <g key={i}>
                    <text textAnchor="end" x={geom.left - 10} y={yy + 4}>
                      {lbl}
                    </text>
                    <line
                      x1={geom.left}
                      x2={geom.right}
                      y1={yy}
                      y2={yy}
                      stroke="var(--sb-line)"
                      strokeDasharray={i < 4 ? '3 4' : undefined}
                    />
                  </g>
                );
              })}
              {geom.xTicks.map((tk, i) => (
                <text key={i} x={tk.x} y={size.h - 4} textAnchor={tk.anchor}>
                  {tk.text}
                </text>
              ))}
              {geom.curves.map((c) => (
                <g key={c.id}>
                  <defs>
                    <linearGradient id={c.id} x2="0" y2="1">
                      <stop stopColor={c.color} stopOpacity="0.24" />
                      <stop offset="1" stopColor={c.color} stopOpacity="0.015" />
                    </linearGradient>
                  </defs>
                  {c.chunks.map((chunk, ci) => {
                    if (chunk.length === 1) {
                      return <circle key={ci} cx={chunk[0][0]} cy={chunk[0][1]} r="2" fill={c.color} />;
                    }
                    const d = buildLinePath(chunk);
                    return (
                      <g key={ci}>
                        <path
                          fill={`url(#${c.id})`}
                          d={`${d} L${chunk[chunk.length - 1][0]},${geom.bottom} H${chunk[0][0]}Z`}
                        />
                        <path
                          stroke={c.color}
                          strokeWidth="2"
                          fill="none"
                          d={d}
                          strokeLinecap="round"
                          strokeLinejoin="round"
                        />
                      </g>
                    );
                  })}
                  <circle cx={c.last[0]} cy={c.last[1]} r="4" fill={c.color} stroke="var(--sb-paper)" strokeWidth="1.2" />
                </g>
              ))}
              {hoveredRow && hoverX != null && (
                <g>
                  <line
                    x1={hoverX}
                    x2={hoverX}
                    y1={geom.top}
                    y2={geom.bottom}
                    stroke="var(--sb-border)"
                    strokeDasharray="4 4"
                  />
                  {spec.fields.map((field, i) => (
                    <circle
                      key={field}
                      cx={hoverX}
                      cy={round1(geom.y(hoveredRow[field] || 0))}
                      r="4.5"
                      fill={geom.colors[i]}
                      stroke="var(--sb-paper)"
                      strokeWidth="1.5"
                    />
                  ))}
                </g>
              )}
            </>
          )}
        </svg>

        {hoveredRow && (
          <div ref={hintRef} className="sb-hint" style={{ left: `${hintLeft}px` }}>
            <time>
              {fmtTime(hoverStart)}
              {data.step > 5 ? ` – ${fmtTime(Math.min(hoveredRow[0] + data.step, data.latest.ts), 'clock')}` : ''}
            </time>
            {spec.fields.map((field, i) => (
              <div key={field} className="sb-row">
                <span>{seriesNames[i]}</span>
                <b>{fmt(hoveredRow[field])}</b>
              </div>
            ))}
          </div>
        )}
      </div>

      <div className="sb-legend sb-row">
        {seriesNames.map((name, i) => (
          <span key={name} className={`sb-row sb-legend-item ${i > 0 ? 'is-alt' : ''}`}>
            <i aria-hidden="true" />
            {name}
            {dual && <b>{fmtRate(liveDualRates[i])}</b>}
          </span>
        ))}
        <small>
          {coverage}
          {unitLabel}
        </small>
      </div>
    </div>
  );
}

function HostCard({ host, latest, t, className = '' }) {
  const cleanOs = (host.os || 'Linux').split(' (')[0].replace(' GNU/Linux', '');
  const cleanModel = (host.model || '–').replace(' Processor', '');
  const longHost = (host.hostname || '').length > 22 || window.location.hostname.length > 32;
  const uptimeLabels = { d: t('system.sb_day'), h: t('system.sb_hour'), m: t('system.sb_min') };
  const specs = [
    [t('system.sb_spec_cpu'), cleanModel],
    [t('system.sb_spec_cores'), `${latest.cores?.length || 0} vCPU`],
    [t('system.sb_spec_kernel'), host.kernel || '–'],
    [t('system.sb_spec_iface'), host.interface || '–'],
    [t('system.sb_spec_uptime'), fmtUptimeZh(latest.uptime, uptimeLabels)],
  ];
  return (
    <aside className={`sb-panel sb-host ${className}`} aria-label={t('system.sb_host_details')}>
      <div className={`sb-machine ${longHost ? 'is-long' : ''}`}>
        <div>
          <h2>{host.hostname || 'localhost'}</h2>
          <span className="sb-address">{window.location.hostname}</span>
          <div className="sb-os sb-row">
            <Server size={15} aria-hidden="true" />
            <span>{cleanOs}</span>
          </div>
        </div>
        <img src={unitImg} alt="" width="600" height="600" />
      </div>
      <dl className="sb-spec">
        {specs.map(([label, val]) => (
          <div key={label} className="sb-row sb-dl-row">
            <dt>{label}</dt>
            <dd>{val}</dd>
          </div>
        ))}
      </dl>
    </aside>
  );
}

export default function System() {
  const { t } = useTranslation();
  const { status } = useStatus();
  const devices = useDevices();
  const deviceKey = devices.selected || 'local';
  const [span, setSpan] = useState(() => {
    try {
      const saved = Number(localStorage.getItem('ll-statbeam-span'));
      return RANGES.some((r) => r.span === saved) ? saved : 900;
    } catch {
      return 900;
    }
  });
  const [metricKey, setMetricKey] = useState('cpu');
  const [paused, setPaused] = useState(false);
  const [data, setData] = useState(() => metricsCache.get(deviceKey) ?? null);
  const [phase, setPhase] = useState(() => (metricsCache.has(deviceKey) ? 'ready' : 'loading'));
  const [error, setError] = useState(null);
  const [connBad, setConnBad] = useState(false);

  const [expanded, setExpanded] = useState(false);
  const bigDialogRef = useRef(null);
  const guideDialogRef = useRef(null);
  const hostDialogRef = useRef(null);
  const reqIdRef = useRef(0);

  const selectSpan = useCallback((next) => {
    setSpan(next);
    try {
      localStorage.setItem('ll-statbeam-span', String(next));
    } catch {
      /* 隐私模式 */
    }
  }, []);

  const fetchMetrics = useCallback(
    async (targetSpan) => {
      const id = ++reqIdRef.current;
      try {
        const res = await api.get(`/metrics?span=${targetSpan}`);
        if (id !== reqIdRef.current) return;
        const kind = classifyMetricsResponse(res);
        if (kind === 'ready') {
          metricsCache.set(deviceKey, res);
          setData(res);
          setPhase('ready');
          setError(null);
          setConnBad(false);
        } else {
          setPhase(kind);
          setError(null);
        }
      } catch (e) {
        if (id !== reqIdRef.current) return;
        setConnBad(true);
        setError(e);
      }
    },
    [deviceKey],
  );

  const legacy = phase === 'legacy';

  useEffect(() => {
    if (paused || legacy) return;
    fetchMetrics(span);
  }, [span, paused, legacy, fetchMetrics]);

  useEffect(() => {
    if (paused || legacy) return undefined;
    const intervalMs = phase === 'warming' ? WARMING_POLL_MS : POLL_MS;
    const timer = setInterval(() => {
      if (!document.hidden) fetchMetrics(span);
    }, intervalMs);
    const onVis = () => {
      if (!document.hidden) fetchMetrics(span);
    };
    document.addEventListener('visibilitychange', onVis);
    return () => {
      clearInterval(timer);
      document.removeEventListener('visibilitychange', onVis);
    };
  }, [span, paused, legacy, phase, fetchMetrics]);

  useEffect(() => {
    const dlg = bigDialogRef.current;
    if (!dlg) return;
    if (expanded && !dlg.open) dlg.showModal();
    else if (!expanded && dlg.open) dlg.close();
  }, [expanded]);

  const handleExport = () => {
    if (!data?.series?.length) return;
    const csv = buildCsv(data);
    const url = URL.createObjectURL(new Blob([csv], { type: 'text/csv;charset=utf-8' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = `statbeam-${data.latest.ts}-${data.span}s.csv`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 2000);
  };

  const handleBackdropClose = (e, closeFn) => {
    const dialog = e.currentTarget;
    if (e.target !== dialog) return;
    const box = dialog.getBoundingClientRect();
    if (e.clientX < box.left || e.clientX > box.right || e.clientY < box.top || e.clientY > box.bottom) {
      closeFn();
    }
  };

  const liveStatus = useMemo(() => {
    if (paused) return { state: 'paused', text: t('system.sb_status_paused') };
    if (connBad) return { state: 'bad', text: t('system.sb_status_disconnected') };
    if (data?.ready && data.server_time - data.latest.ts > 16) {
      return { state: 'bad', text: t('system.sb_status_delayed') };
    }
    return { state: 'ok', text: t('system.sb_status_live') };
  }, [paused, connBad, data, t]);

  if (!data?.ready) {
    return (
      <div className="sb-root">
        <div className="sb-toolbar">
          <div className="sb-toolbar-title">
            <h1>{t('system.sb_overview')}</h1>
            <DeviceSwitcher perDevice helpUrl={webUrl(status, '/docs/remote')} />
          </div>
        </div>
        <ErrorNote error={error} />
        {!error && phase === 'warming' && (
          <p className="muted small" style={{ marginBottom: 12 }}>
            {t('system.warming')}
          </p>
        )}
        {!error && phase === 'legacy' && (
          <p className="muted small" style={{ marginBottom: 12 }}>
            {t('system.sb_legacy_client')}
          </p>
        )}
        {phase !== 'legacy' && (
          <>
            <div className="sb-summary">
              {CARD_KEYS.map((k) => (
                <Skeleton key={k} height={132} />
              ))}
            </div>
            <div style={{ marginTop: 16 }}>
              <Skeleton height={340} />
            </div>
          </>
        )}
      </div>
    );
  }

  const { host, latest } = data;
  const memUsed = Math.max(0, latest.mem_total - latest.mem_available);
  const memPct = latest.mem_total > 0 ? (memUsed / latest.mem_total) * 100 : 0;
  const diskPct = latest.disk_total > 0 ? (latest.disk_used / latest.disk_total) * 100 : 0;
  const diskReserved = Math.max(0, latest.disk_total - latest.disk_used - latest.disk_free);
  const activeCard = metricKey === 'io' ? 'disk' : metricKey;
  const cleanOs = (host.os || 'Linux').split(' (')[0].replace(' GNU/Linux', '');

  const rxFull = fmtRate(latest.rx_bps);
  const txFull = fmtRate(latest.tx_bps);

  const cards = [
    {
      key: 'cpu',
      name: t('system.sb_cpu_name'),
      value: fmtPct(latest.cpu),
      caption: (
        <>
          {t('system.sb_cores_load', { n: latest.cores?.length || 0, load: (latest.load1 ?? 0).toFixed(2) })}
        </>
      ),
    },
    {
      key: 'mem',
      name: t('system.sb_mem_name'),
      value: fmtPct(memPct),
      caption: `${fmtAmount(memUsed)} / ${fmtAmount(latest.mem_total)}`,
    },
    {
      key: 'disk',
      name: t('system.sb_disk_name'),
      value: fmtPct(diskPct),
      caption: `${fmtAmount(latest.disk_used)} / ${fmtAmount(latest.disk_total)}`,
    },
    {
      key: 'net',
      name: t('system.sb_net_name'),
      value: fmtRate((latest.rx_bps || 0) + (latest.tx_bps || 0)),
      caption: (
        <>
          <span className="sb-flow sb-flow-rx">
            <ArrowDown size={13} aria-hidden="true" />
            <span className="sb-flow-full">{rxFull}</span>
            <span className="sb-flow-compact">{compactRate(rxFull)}</span>
          </span>
          <span className="sb-flow sb-flow-tx">
            <ArrowUp size={13} aria-hidden="true" />
            <span className="sb-flow-full">{txFull}</span>
            <span className="sb-flow-compact">{compactRate(txFull)}</span>
          </span>
        </>
      ),
    },
  ];

  return (
    <div className="sb-root">
      <div className="sb-toolbar">
        <div className="sb-toolbar-title">
          <h1>{t('system.sb_overview')}</h1>
          <DeviceSwitcher perDevice helpUrl={webUrl(status, '/docs/remote')} />
          <div className="sb-live" data-state={liveStatus.state}>
            <span className="sb-led" aria-hidden="true" />
            <span role="status">{liveStatus.text}</span>
            <button
              type="button"
              className="sb-icon-btn"
              aria-label={paused ? t('system.sb_resume') : t('system.sb_pause')}
              title={paused ? t('system.sb_resume') : t('system.sb_pause')}
              onClick={() => setPaused((p) => !p)}
            >
              {paused ? <Play size={14} /> : <Pause size={14} />}
            </button>
          </div>
        </div>

        <button
          type="button"
          className="sb-machine-summary"
          aria-haspopup="dialog"
          onClick={() => hostDialogRef.current?.showModal()}
        >
          <img src={unitImg} alt="" width="600" height="600" />
          <span className="sb-machine-summary-text">
            <strong>{host.hostname || 'localhost'}</strong>
            <span className="sb-machine-summary-spec">
              {[cleanOs, `${latest.cores?.length || 0} vCPU`, fmtAmount(latest.mem_total)].join(' · ')}
            </span>
          </span>
          <ChevronRight size={18} className="sb-machine-summary-chev" aria-hidden="true" />
        </button>

        <div className="sb-toolbar-right">
          <div className="sb-range" role="group" aria-label={t('system.range')}>
            {RANGES.map((r) => (
              <button
                key={r.span}
                type="button"
                aria-pressed={span === r.span}
                onClick={() => selectSpan(r.span)}
              >
                {t(`system.sb_range_${r.key}`)}
              </button>
            ))}
          </div>
          <button
            type="button"
            className="sb-icon-btn sb-export"
            title={t('system.sb_export_csv')}
            aria-label={t('system.sb_export_csv')}
            onClick={handleExport}
          >
            <Download size={16} />
          </button>
        </div>
      </div>

      {/* 四项资源卡片 */}
      <section className="sb-summary" role="group" aria-label={t('system.sb_select_metric')}>
        {cards.map((c) => {
          const Icon = CARD_ICONS[c.key];
          const [num, suffix] = splitValue(c.value);
          return (
            <button
              key={c.key}
              type="button"
              className="sb-card"
              data-key={c.key}
              aria-pressed={activeCard === c.key}
              onClick={() => setMetricKey(c.key)}
            >
              <span className="sb-card-head sb-row">
                <span className="sb-badge">
                  <Icon size={17} aria-hidden="true" />
                </span>
                <span>{c.name}</span>
                <ArrowUpRight size={16} className="sb-card-arrow" aria-hidden="true" />
              </span>
              <span className="sb-meter">
                <span className="sb-value">
                  {num}
                  {suffix && <small>{suffix}</small>}
                </span>
                <Sparkline metricKey={c.key} data={data} />
              </span>
              <span className="sb-caption">{c.caption}</span>
            </button>
          );
        })}
      </section>

      {/* 主趋势图 + 主机信息 */}
      <section className="sb-middle" aria-label={t('system.sb_history_and_host')}>
        <TrendPanel
          data={data}
          metricKey={metricKey}
          span={span}
          expanded={false}
          onToggleExpand={() => setExpanded(true)}
          onSelectMetric={setMetricKey}
          onSelectSpan={selectSpan}
          t={t}
        />
        <HostCard host={host} latest={latest} t={t} className="sb-host-inline" />
      </section>

      {/* 底部实时资源明细 */}
      <section className="sb-panel sb-lower" data-active={activeCard} aria-label={t('system.sb_details')}>
        <div className="sb-detail" data-key="cpu">
          <h3 className="sb-row">
            <Cpu size={16} aria-hidden="true" />
            {t('system.sb_core_usage')}
          </h3>
          <div className="sb-cores">
            {(latest.cores || []).map((v, i) => (
              <span
                key={i}
                className="sb-core"
                title={`CPU ${i} · ${fmtPct(v)}`}
                style={{
                  backgroundColor: `color-mix(in srgb, var(--sb-accent) ${Math.round(v * 0.48 + 5)}%, var(--sb-tint))`,
                }}
              >
                <span className="sb-core-id">{String(i).padStart(2, '0')}</span>
                <span>
                  {Math.round(v)}
                  <small>%</small>
                </span>
              </span>
            ))}
          </div>
          <div className="sb-row sb-load" title={t('system.sb_load_tip')}>
            <span className="sb-load-wide">{t('system.sb_load')}</span>
            <b>
              {[latest.load1, latest.load5, latest.load15].map((n, i) => (
                <span key={i}>
                  <span className="sb-load-phone">{t('system.sb_load_n', { n: [1, 5, 15][i] })}</span>
                  {(n ?? 0).toFixed(2)}
                </span>
              ))}
            </b>
          </div>
        </div>

        <div className="sb-detail" data-key="mem">
          <h3 className="sb-row">
            <MemoryStick size={16} aria-hidden="true" />
            {t('system.sb_mem_alloc')}
          </h3>
          <div className="sb-track" aria-hidden="true">
            <i style={{ width: `${clamp(memPct, 0, 100)}%` }} />
          </div>
          <dl>
            <div className="sb-row sb-dl-row">
              <dt>{t('system.sb_used')}</dt>
              <dd>{fmtAmount(memUsed)}</dd>
            </div>
            <div className="sb-row sb-dl-row">
              <dt>{t('system.sb_available')}</dt>
              <dd>{fmtAmount(latest.mem_available)}</dd>
            </div>
            <div className="sb-row sb-dl-row">
              <dt>{t('system.swap')}</dt>
              <dd>
                {fmtAmount(latest.swap_used)} / {fmtAmount(latest.swap_total)}
              </dd>
            </div>
          </dl>
        </div>

        <div className="sb-detail" data-key="disk">
          <h3 className="sb-row">
            <HardDrive size={16} aria-hidden="true" />
            {t('system.sb_root_part')}
          </h3>
          <div className="sb-track" aria-hidden="true">
            <i style={{ width: `${clamp(diskPct, 0, 100)}%` }} />
          </div>
          <dl>
            <div className="sb-row sb-dl-row">
              <dt>{t('system.sb_used')}</dt>
              <dd>{fmtAmount(latest.disk_used)}</dd>
            </div>
            <div className="sb-row sb-dl-row">
              <dt>{t('system.sb_available')}</dt>
              <dd>{fmtAmount(latest.disk_free)}</dd>
            </div>
            <div className="sb-row sb-dl-row">
              <dt>{t('system.sb_reserved')}</dt>
              <dd>{fmtAmount(diskReserved)}</dd>
            </div>
          </dl>
        </div>

        <div className="sb-detail" data-key="net">
          <h3 className="sb-row">
            <ArrowDownUp size={16} aria-hidden="true" />
            {t('system.sb_net_traffic')}
          </h3>
          <dl>
            <div className="sb-row sb-dl-row">
              <dt>{t('system.sb_rx_rate')}</dt>
              <dd>{rxFull}</dd>
            </div>
            <div className="sb-row sb-dl-row">
              <dt>{t('system.sb_tx_rate')}</dt>
              <dd>{txFull}</dd>
            </div>
            <div className="sb-row sb-dl-row">
              <dt>{t('system.sb_rx_total')}</dt>
              <dd>{fmtAmount(latest.rx_bytes)}</dd>
            </div>
            <div className="sb-row sb-dl-row">
              <dt>{t('system.sb_tx_total')}</dt>
              <dd>{fmtAmount(latest.tx_bytes)}</dd>
            </div>
          </dl>
        </div>
      </section>

      <ResourceGuardian key={deviceKey} />
      <EgressIpCard key={deviceKey} devId={devices.selected ?? null} />

      <footer className="sb-footer sb-row">
        <div className="sb-row sb-footer-group">
          <Clock3 size={14} aria-hidden="true" />
          <span>{t('system.sb_updated_at', { time: fmtTime(latest.ts) })}</span>
        </div>
        <div className="sb-row sb-footer-group">
          <Database size={14} aria-hidden="true" />
          <span>{t('system.sb_retention')}</span>
          <button
            type="button"
            className="sb-icon-btn"
            aria-label={t('system.sb_guide_title')}
            title={t('system.sb_guide_title')}
            onClick={() => guideDialogRef.current?.showModal()}
          >
            <CircleHelp size={15} />
          </button>
        </div>
      </footer>

      {/* 放大趋势图弹窗 */}
      <dialog
        ref={bigDialogRef}
        className="sb-dialog sb-big"
        onCancel={(e) => {
          e.preventDefault();
          setExpanded(false);
        }}
        onClick={(e) => handleBackdropClose(e, () => setExpanded(false))}
      >
        {expanded && (
          <TrendPanel
            data={data}
            metricKey={metricKey}
            span={span}
            expanded
            onToggleExpand={() => setExpanded(false)}
            onSelectMetric={setMetricKey}
            onSelectSpan={selectSpan}
            t={t}
          />
        )}
      </dialog>

      {/* 移动端主机详情弹窗 */}
      <dialog
        ref={hostDialogRef}
        className="sb-dialog sb-sheet"
        onClick={(e) => handleBackdropClose(e, () => hostDialogRef.current?.close())}
      >
        <div className="sb-sheet-head sb-row">
          <h2>{t('system.sb_host_details')}</h2>
          <button
            type="button"
            className="sb-icon-btn"
            aria-label={t('action.close')}
            onClick={() => hostDialogRef.current?.close()}
          >
            <X size={17} />
          </button>
        </div>
        <HostCard host={host} latest={latest} t={t} />
      </dialog>

      {/* 指标说明弹窗 */}
      <dialog
        ref={guideDialogRef}
        className="sb-dialog sb-sheet sb-guide"
        onClick={(e) => handleBackdropClose(e, () => guideDialogRef.current?.close())}
      >
        <div className="sb-sheet-head sb-row">
          <h2>{t('system.sb_guide_title')}</h2>
          <button
            type="button"
            className="sb-icon-btn"
            aria-label={t('action.close')}
            onClick={() => guideDialogRef.current?.close()}
          >
            <X size={17} />
          </button>
        </div>
        <dl>
          <dt>{t('system.sb_guide_time_t')}</dt>
          <dd>{t('system.sb_guide_time_d')}</dd>
          <dt>{t('system.sb_guide_cpu_t')}</dt>
          <dd>{t('system.sb_guide_cpu_d')}</dd>
          <dt>{t('system.sb_guide_disk_t')}</dt>
          <dd>{t('system.sb_guide_disk_d')}</dd>
          <dt>{t('system.sb_guide_net_t')}</dt>
          <dd>{t('system.sb_guide_net_d')}</dd>
          <dt>{t('system.sb_guide_csv_t')}</dt>
          <dd>{t('system.sb_guide_csv_d')}</dd>
        </dl>
      </dialog>
    </div>
  );
}
