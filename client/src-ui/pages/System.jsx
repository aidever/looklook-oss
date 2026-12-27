import { saveExport } from '../shared/DownloadManager.jsx';
// 系统监控（移植自 Statbeam）：CPU、内存、磁盘、网络实时指标与 30 天本地 SQLite 历史趋势。
import { touchUi, useLayer } from '../shared/layers.js';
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
  ShieldCheck,
  Globe,
  Activity,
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
  fieldStats,
  selectedWindow,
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

const RATE_KEYS = {
  io: ['read_bps', 'write_bps'],
  net: ['rx_bps', 'tx_bps'],
  paging: ['swap_in_bps', 'swap_out_bps'],
  dram: ['dram_read_bps', 'dram_write_bps'],
};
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
    const last = chunks.at(-1)?.at(-1);
    if (!last) return null;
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
              <stop stopColor="currentColor" stopOpacity="0.11" />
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

function RangePicker({ span, selectSpan, t }) {
  return (
    <div className="sb-range" role="group" aria-label={t('system.range')}>
      {RANGES.map((r) => (
        <button key={r.span} type="button" aria-pressed={span === r.span} onClick={() => selectSpan(r.span)}>
          <span className="sb-range-short">{t(`system.sb_range_short_${r.key}`)}</span>
          <span className="sb-range-full">{t(`system.sb_range_${r.key}`)}</span>
        </button>
      ))}
    </div>
  );
}

function TrendPanel({
  data, metricKey, expanded, onToggleExpand, onSelectMetric, controls, t,
  cursor, setCursor, onZoom,
}) {
  const chartRef = useRef(null);
  const drag = useRef(null);
  const [selection, setSelection] = useState(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const { span, series, step } = data;
  const end = data.end ?? data.latest.ts;
  const spec = METRICS[metricKey];
  const dual = spec.fields.length === 2;
  const fmt = (v) => v == null ? '—' : dual ? fmtRate(v) : fmtPct(v);
  const isDisk = expanded && (metricKey === 'disk' || metricKey === 'io');
  const names = metricKey === 'net' ? ['rx', 'tx'] : metricKey === 'paging' ? ['swap_in', 'swap_out'] : ['read', 'write'];
  const title = t(`system.sb_${metricKey}_trend`);
  const stats = useMemo(() => spec.fields.map((field) => {
    const result = fieldStats(data, field);
    if (!dual && result.peak == null && data.peaks?.[metricKey] != null && result.mean != null) {
      return { ...result, peak: data.peaks[metricKey] };
    }
    return result;
  }), [data, spec, dual, metricKey]);
  const available = stats.some((s) => s.mean != null);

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
  }, [expanded, available]);

  const geom = useMemo(() => {
    const series = data?.series;
    if (!series?.length || size.w < 1 || size.h < 1) return null;
    const { first, interval } = data;
    const compact = size.w < 490;
    const top = 10;
    const bottom = size.h - 28;
    const right = size.w - (compact ? 6 : 18);

    const major = Math.max(0, ...stats.map((s) => s.peak ?? 0), ...series.flatMap((r) => spec.fields.map((f) => r[f] || 0)));
    const speedUnit = dual ? clamp(major > 0 ? Math.floor(Math.log(major) / Math.log(1024)) : 0, 0, 5) : 0;
    const factor = 1024 ** speedUnit;
    const ceiling = dual
      ? factor * 4 * niceCeiling(Math.max(0.25, (major * 1.06) / (4 * factor)))
      : [1, 2, 4, 10, 20, 40, 60, 80, 100].find((v) => v >= major * 1.12) || 100;
    const suffix = dual ? `${['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'][speedUnit]}/s` : '%';
    const yLabel = (n) => `${Number((n / factor).toFixed(2))}${dual ? ' ' : ''}${suffix}`;
    const yLabels = Array.from({ length: 5 }, (_, i) => yLabel(ceiling * (1 - i / 4)));
    const axisSize = 11.2;
    const left = compact ? (dual ? 78 : 48) : 85;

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
      const chunks = splitChunks(series, step, (r) => r[field], x, y);
      const range = (k) => splitChunks(series, step, (_, i) => {
        const bound = data.bounds?.[i]?.[field - 2];
        return bound?.[0] != null && bound[1] != null ? bound[k] : null;
      }, x, y);
      const high = range(1);
      const bands = range(0).map((low, i) => [...low, ...high[i].reverse()].join(' '));
      const { peakIndex, peak } = stats[idx];
      const lastChunk = chunks[chunks.length - 1];
      const last = lastChunk?.at(-1);
      return {
        bands,
        peak: peakIndex != null && peak > 0 ? [x(series[peakIndex]), y(peak)] : null,
        id: `sb-curve-${expanded ? 'big' : 'main'}-${metricKey}-${idx}`,
        color: colors[idx],
        paths: chunks.map((points) => ({ points, d: buildLinePath(points) })),
        last,
      };
    });

    return { left, right, top, bottom, yLabels, xTicks, curves, colors, x, y, start, end, offset };
  }, [data, size.w, size.h, spec.fields, dual, span, metricKey, expanded, stats, step, end]);

  const timestamp = (clientX) => {
    const px = clientX - chartRef.current.getBoundingClientRect().left;
    return geom.start + (geom.end - geom.start) * clamp((px - geom.left) / (geom.right - geom.left), 0, 1);
  };
  const inspect = (time) => {
    const index = nearestIndex(series, time - geom.offset);
    const sample = series[index]?.[0];
    setCursor(Math.abs(sample + geom.offset - time) <= step * 0.85 ? sample : null);
  };
  const cancelDrag = () => {
    drag.current = null;
    setSelection(null);
  };
  const onPointerDown = (e) => {
    if (!geom || e.button !== 0 || !e.isPrimary) return;
    const time = timestamp(e.clientX);
    drag.current = { id: e.pointerId, x: e.clientX, time };
    e.currentTarget.setPointerCapture(e.pointerId);
    inspect(time);
  };
  const onPointerMove = (e) => {
    if (!geom || !e.isPrimary) return;
    const time = timestamp(e.clientX);
    const start = drag.current;
    if (start?.id === e.pointerId && e.pointerType === 'mouse' && onZoom) {
      setSelection(Math.abs(e.clientX - start.x) >= 6 ? [start.time, time] : null);
    }
    if (start || e.pointerType === 'mouse') inspect(time);
  };
  const onPointerUp = (e) => {
    const start = drag.current;
    if (start?.id !== e.pointerId) return;
    if (geom && onZoom && e.pointerType === 'mouse' && Math.abs(e.clientX - start.x) >= 6) {
      const range = selectedWindow(start.time, timestamp(e.clientX));
      if (range) onZoom(range);
    }
    cancelDrag();
  };
  const hoverIdx = cursor == null ? -1 : nearestIndex(series, cursor);
  const hoveredRow = series[hoverIdx]?.[0] === cursor ? series[hoverIdx] : null;
  const hoverX = hoveredRow && geom ? round1(geom.x(hoveredRow)) : null;
  const onKeyDown = (e) => {
    if (e.key === 'Escape') {
      cancelDrag();
      setCursor(null);
      return;
    }
    const last = series.length - 1;
    const cur = hoveredRow ? hoverIdx : last;
    const next = { ArrowLeft: cur - 1, ArrowRight: cur + 1, Home: 0, End: last }[e.key];
    if (next === undefined || last < 0) return;
    e.preventDefault();
    setCursor(series[clamp(next, 0, last)][0]);
  };

  const unitLabel =
    data.step < 60
      ? t('system.sb_step_sec', { n: data.step })
      : t('system.sb_step_min', { n: Math.round(data.step / 60) });
  const liveRates = dual && !hoveredRow && end === data.latest.ts && available;
  const time = hoveredRow ? Math.max(hoveredRow[0], data.first, end - span) : null;
  const focusWindow = time == null ? null : selectedWindow(
    Math.max(data.first, end - span, time - step * 3),
    Math.min(end, time + step * 4),
  );
  return (
    <div className="sb-panel sb-trend" data-key={spec.colorKey}
      onPointerLeave={(e) => {
        if (e.pointerType === 'mouse' && !drag.current) setCursor(null);
      }}>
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
        <span className="sb-resolution">{unitLabel}</span>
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

      {controls}
      <div className="sb-values" data-dual={dual} aria-live={hoveredRow ? 'polite' : 'off'}>
        {spec.fields.map((field, i) => {
          const high = hoveredRow
            ? data.bounds?.[hoverIdx]?.[field - 2]?.[1] ?? (step === 5 ? hoveredRow[field] : null)
            : stats[i].peak;
          return (
            <div className="sb-row" key={field}>
              <span className={`sb-row sb-legend-item ${i ? 'is-alt' : ''}`}>
                <i aria-hidden="true" />
                {dual && <span>{t(`system.sb_${names[i]}`)}</span>}
                {hoveredRow && step === 5 ? (!dual && t('system.sb_sample')) : t('system.sb_avg')}
                <b>{fmt(hoveredRow ? hoveredRow[field] : stats[i].mean)}</b>
              </span>
              {liveRates && <span>{t('system.sb_latest')} <b>{fmt(data.latest[RATE_KEYS[metricKey][i]])}</b></span>}
              <span>{t('system.sb_peak')} <b>{fmt(high)}</b></span>
            </div>
          );
        })}
      </div>
      {!available && <div className="sb-empty">{t(series.length ? 'system.sb_unavailable' : 'system.sb_empty')}</div>}
      <div
        ref={chartRef}
        className="sb-chart" hidden={!available}
        tabIndex={0}
        role="group"
        aria-label={title}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={() => { cancelDrag(); setCursor(null); }}
        onLostPointerCapture={cancelDrag}
        onBlur={(e) => {
          if (!e.currentTarget.parentElement.contains(e.relatedTarget)) setCursor(null);
        }}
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
                      <stop stopColor={c.color} stopOpacity="0.11" />
                      <stop offset="1" stopColor={c.color} stopOpacity="0.015" />
                    </linearGradient>
                  </defs>
                  {c.bands.map((points, i) => (
                    <polygon key={i} points={points} fill={c.color} opacity="0.16" />
                  ))}
                  {c.paths.map(({ points: chunk, d }, ci) => {
                    if (chunk.length === 1) {
                      return <circle key={ci} cx={chunk[0][0]} cy={chunk[0][1]} r="2" fill={c.color} />;
                    }
                    return (
                      <g key={ci}>
                        <path
                          fill={`url(#${c.id})`}
                          d={`${d} L${chunk[chunk.length - 1][0]},${geom.bottom} H${chunk[0][0]}Z`}
                        />
                        <path
                          stroke={c.color}
                          strokeWidth="1.55"
                          fill="none"
                          d={d}
                          strokeLinecap="round"
                          strokeLinejoin="round"
                        />
                      </g>
                    );
                  })}
                  {c.last && <circle cx={c.last[0]} cy={c.last[1]} r="3" fill={c.color} />}
                  {c.peak && <circle cx={c.peak[0]} cy={c.peak[1]} r="3" stroke={c.color} strokeWidth="1.5" fill="var(--sb-paper)" />}
                </g>
              ))}
              {selection && (
                <rect x={geom.x([Math.min(...selection) - geom.offset])} y={geom.top}
                  width={Math.abs(selection[1] - selection[0]) * (geom.right - geom.left) / (geom.end - geom.start)}
                  height={geom.bottom - geom.top} fill="var(--sb-accent)" opacity=".18" />
              )}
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
                  {spec.fields.map((field, i) => hoveredRow[field] != null && (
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

      </div>
      <div className="sb-caption-row sb-row">
        {hoveredRow ? (
          <>
            <time>{fmtTime(time)}{step > 5 && ` – ${fmtTime(Math.min(end, hoveredRow[0] + step), 'clock')}`}</time>
            {focusWindow && onZoom && (
              <button type="button" onClick={() => onZoom(focusWindow)}>{t('system.sb_focus')}</button>
            )}
          </>
        ) : (
          <>
            <span>{geom?.curves.some((curve) => curve.bands.length) ? t('system.sb_band') : t('system.sb_sample')}</span>
            <span>{fmtTime(Math.max(data.first, end - span), span < 480 ? 'seconds' : 'short')} – {fmtTime(end, span >= 86400 ? 'short' : span < 480 ? 'seconds' : 'clock')}</span>
          </>
        )}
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
  const devices = useDevices();
  const deviceKey = devices.selected || 'local';
  return <Monitor key={deviceKey} deviceKey={deviceKey} devices={devices} />;
}

function Monitor({ deviceKey, devices }) {
  const { t } = useTranslation();
  const { status } = useStatus();
  const [zoom, setZoom] = useState(null);
  const [cursor, setCursor] = useState(null);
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
  const [sheet, setSheet] = useState(null);
  useLayer(touchUi && expanded, () => setExpanded(false));
  useLayer(touchUi && Boolean(sheet), () => sheet.current?.close());
  const previousSpan = useRef(0);
  const previousZoom = useRef(null);

  const selectSpan = useCallback((next) => {
    setZoom(null);
    setCursor(null);
    setSpan(next);
    try {
      localStorage.setItem('ll-statbeam-span', String(next));
    } catch {
      /* 隐私模式 */
    }
  }, []);

  const legacy = phase === 'legacy';
  useEffect(() => {
    if (legacy) return;
    let disposed = false;
    let pending = false;
    let timer;
    const refresh = async () => {
      if (pending || disposed) return;
      pending = true;
      clearTimeout(timer);
      let delay = POLL_MS;
      try {
        const query = zoom ? `span=${zoom.span}&until=${zoom.until}` : `span=${span}`;
        const res = await api.get(`/metrics?${query}`);
        if (disposed) return;
        const kind = classifyMetricsResponse(res);
        if (kind === 'ready') {
          if (!zoom) metricsCache.set(deviceKey, res);
          setData(res);
          setConnBad(false);
        } else if (kind === 'warming') {
          delay = WARMING_POLL_MS;
        }
        setPhase(kind);
        setError(null);
      } catch (e) {
        if (!disposed) {
          setConnBad(true);
          setError(e);
        }
      } finally {
        pending = false;
        if (!disposed && !paused && !document.hidden) timer = setTimeout(refresh, delay);
      }
    };
    const onVis = () => {
      if (document.hidden) clearTimeout(timer);
      else if (!paused) refresh();
    };
    // Pause stops automatic polling. Explicit range changes still load once.
    if (!paused || previousSpan.current !== span || previousZoom.current !== zoom) refresh();
    previousSpan.current = span;
    previousZoom.current = zoom;
    document.addEventListener('visibilitychange', onVis);
    return () => {
      disposed = true;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', onVis);
    };
  }, [deviceKey, span, zoom, paused, legacy]);

  useEffect(() => {
    setCursor(null);
    const dlg = bigDialogRef.current;
    if (!dlg) return;
    if (expanded && !dlg.open) dlg.showModal();
    else if (!expanded && dlg.open) dlg.close();
  }, [expanded]);

  const handleExport = () => {
    if (!data?.series?.length) return;
    const csv = buildCsv(data);
    saveExport(new Blob([csv], { type: 'text/csv;charset=utf-8' }), `statbeam-${data.end ?? data.latest.ts}-${data.span}s.csv`);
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

  const [guardian, setGuardian] = useState('');
  const [network, setNetwork] = useState('');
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
  const activeCard = metricKey === 'io' ? 'disk' : metricKey === 'wait' ? 'cpu' : CARD_KEYS.includes(metricKey) ? metricKey : 'mem';
  const openChart = (key) => {
    setMetricKey(key);
    setCursor(null);
    setExpanded(true);
  };
  const chartProps = {
    data, t, cursor, setCursor,
    onZoom: data.end == null ? null : (selection) => {
      setCursor(null);
      setZoom(selection);
    },
  };
  const picker = <RangePicker span={zoom ? null : span} selectSpan={selectSpan} t={t} />;
  const switching = zoom ? data.end !== zoom.until || data.span !== zoom.span : data.span !== span;
  const context = (
    <div className="sb-context sb-row">
      {zoom && <button type="button" onClick={() => selectSpan(span)}>{t('system.sb_reset')}</button>}
      <span role="status">{connBad ? t('system.sb_status_disconnected') : switching ? t('system.sb_loading') :
        zoom ? `${fmtTime(data.end - data.span)} – ${fmtTime(data.end)}` :
        data.end != null ? t('system.sb_interact') : t('system.sb_sample')}</span>
    </div>
  );
  const chartKeys = ['cpu', 'mem', 'io', 'net', 'dram', 'psi', 'wait', 'paging', 'swap'];
  const visible = chartKeys.filter((key) => ['cpu', 'mem', 'io', 'net'].includes(key) ||
    data.series.some((row) => METRICS[key].fields.some((f) => row[f] != null)));
  const missing = chartKeys.filter((key) => !visible.includes(key));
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
          onClick={() => { hostDialogRef.current?.showModal(); setSheet(hostDialogRef); }}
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
          {picker}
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
              onClick={() => openChart(c.key)}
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

      <nav className="sb-jumps" aria-label={t('system.sb_overview')}>
        {[
          ['sys-details', Activity, t('system.sb_details'), fmtTime(latest.ts)],
          ['sys-guardian', ShieldCheck, t('system.sb_guardian'), guardian],
          ['sys-egress', Globe, t('system.sb_ip'), network],
        ].map(([id, Icon, label, value]) => (
          <button type="button" key={id} onClick={e => {
            const panel = e.currentTarget.closest('.sb-root').querySelector('#' + id);
            panel.focus({ preventScroll: true });
            panel.scrollIntoView({ block: 'start' });
          }}>
            <Icon size={16} />
            <span>{label}</span>
            <strong>{value}</strong>
            <ChevronRight size={14} />
          </button>
        ))}
      </nav>
      <div className="sb-trend-range-mobile">{picker}</div>
      {context}
      <section className="sb-middle" aria-label={t('system.sb_history_and_host')}>
        {visible.map((key) => (
          <TrendPanel key={key} {...chartProps} metricKey={key} onToggleExpand={() => openChart(key)} />
        ))}
        <HostCard host={host} latest={latest} t={t} className="sb-host-inline" />
      </section>
      {missing.length > 0 && (
        <p className="sb-missing">
          {t('system.sb_unavailable')} · {missing.map((key) => {
            if (key === 'swap' && !latest.swap_total) return t('system.sb_no_swap');
            if (key === 'dram' && latest.dram_read_bps == null) return t('system.sb_no_dram');
            return t(`system.sb_${key}_trend`);
          }).join(' / ')}
        </p>
      )}

      {/* 底部实时资源明细 */}
      <section id="sys-details" tabIndex={-1} className="sb-panel sb-lower" data-active={activeCard} aria-label={t('system.sb_details')}>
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
            onClick={() => { guideDialogRef.current?.showModal(); setSheet(guideDialogRef); }}
          >
            <CircleHelp size={15} />
          </button>
        </div>
      </footer>
      <ResourceGuardian onSummary={setGuardian} />
      <EgressIpCard onSummary={setNetwork} devId={devices.selected ?? null} />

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
            {...chartProps}
            metricKey={metricKey}
            expanded
            controls={<><div className="sb-trend-range-mobile">{picker}</div>{context}</>}
            onToggleExpand={() => setExpanded(false)}
            onSelectMetric={setMetricKey}
          />
        )}
      </dialog>

      {/* 移动端主机详情弹窗 */}
      <dialog
        ref={hostDialogRef}
        onClose={() => setSheet(null)}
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
        onClose={() => setSheet(null)}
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
