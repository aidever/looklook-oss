// 全局资源与出口 IP 微小组件（桌面展开侧栏、桌面收起窄栏、手机顶栏）+ 统一 Popover + /system 出口 IP 详情卡。
// 数据主通道复用 `/api/status`（SSE `/status/events` 推送）里的 `status.metrics`，不新增前端全局轮询；
// 异常仅在图标/胶囊上静默变色，不弹 Toast 打断工作流。
import { useLayer } from '../shared/layers.js';
import {
  AlertTriangle,
  ArrowRight,
  Check,
  Copy,
  Cpu,
  Globe,
  HardDrive,
  MemoryStick,
  RefreshCw,
  X,
} from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';

import { useStatus } from '../App.jsx';
import { aiProbeInfo } from './aiProbe.js';
import { deviceApi } from './api.js';
import { useDevices } from './devices.jsx';
import { useRouter } from './router.jsx';
import { subscribe } from './subscribe.js';
import { Button, Card, ErrorNote, Switch, useAction } from './ui.jsx';

function useLiveMetrics(statusMetrics) {
  const devices = useDevices();
  const devId = devices?.selected ?? null;
  const [live, setLive] = useState(null);
  useEffect(() => {
    setLive(null);
    return subscribe(devId, '/metrics/events', (d) => {
      if (d && 'metrics' in d) setLive(d.metrics);
    });
  }, [devId]);
  return live ?? statusMetrics ?? null;
}

function fmtBytes(n, digits = 1) {
  if (n == null || Number.isNaN(n)) return '–';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${i === 0 ? Math.round(v) : v.toFixed(v >= 100 ? 0 : digits)} ${units[i]}`;
}

function fmtIntPct(n) {
  if (n == null || Number.isNaN(n)) return '–';
  return `${Math.round(n)}%`;
}

// 部分系统无法显示旗帜 emoji，统一使用地区代码，仅在展示时加前缀。
function countryCode(code) {
  if (typeof code !== 'string' || !/^[a-z]{2}$/i.test(code)) return null;
  const upper = code.toUpperCase();
  return ['HK', 'MO', 'TW'].includes(upper) ? `CN-${upper}` : upper;
}

function fmtRelative(ts, t) {
  if (!ts) return t('system.egress_checking');
  const sec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (sec < 30) return t('system.egress_just_now');
  if (sec < 3600) return t('system.egress_mins_ago', { n: Math.max(1, Math.floor(sec / 60)) });
  return t('system.egress_hours_ago', { n: Math.floor(sec / 3600) });
}

function fmtClock(ts) {
  if (!ts) return '';
  return new Date(ts).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
}

function copyText(text) {
  if (!text) return;
  if (navigator.clipboard?.writeText) {
    navigator.clipboard.writeText(text).catch(() => fallbackCopy(text));
  } else {
    fallbackCopy(text);
  }
}

function fallbackCopy(text) {
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.style.position = 'fixed';
  ta.style.opacity = '0';
  document.body.appendChild(ta);
  ta.select();
  try {
    document.execCommand('copy');
  } catch {
    /* ignore */
  }
  document.body.removeChild(ta);
}

function usageLabel(type, t) {
  switch (type) {
    case 'residential':
      return t('system.egress_type_residential');
    case 'datacenter':
      return t('system.egress_type_datacenter');
    case 'mobile':
      return t('system.egress_type_mobile');
    case 'business':
      return t('system.egress_type_business');
    default:
      return t('system.egress_type_unknown');
  }
}

function AiResults({ ai }) {
  const { t } = useTranslation();
  const split = Boolean(ai.endpoints?.length);
  const kinds = split ? ['api', 'web'] : ['summary'];
  return (
    <table className="gmon-ai-table">
      {split && <thead><tr><td /><th scope="col">API</th><th scope="col">{t('ai_net.web')}</th></tr></thead>}
      <tbody>
        {['claude', 'openai', 'gemini'].map((provider, index) => (
          <tr key={provider}>
            <th scope="row">{['Claude', 'OpenAI', 'Gemini'][index]}</th>
            {kinds.map((kind) => {
              const item = split
                ? ai.endpoints.find((entry) => entry.provider === provider && entry.kind === kind)
                : { status: ai[provider] };
              const info = aiProbeInfo(item || {}, t);
              return (
                <td key={kind}>
                  <span className={`gmon-ai-pill gmon-ai-${info.cls}`} title={item?.http_status ? `HTTP ${item.http_status}` : undefined}>
                    <i aria-hidden="true" />{info.text}
                  </span>
                </td>
              );
            })}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function computeLevels(metrics) {
  const cpu = metrics?.cpu ?? null;
  const mem = metrics?.mem ?? null;
  const disk = metrics?.disk ?? null;
  const cpuLvl = cpu == null ? 'normal' : cpu >= 85 ? 'danger' : cpu >= 70 ? 'warn' : 'normal';
  const memLvl = mem == null ? 'normal' : mem >= 85 ? 'danger' : mem >= 75 ? 'warn' : 'normal';
  const diskLvl = disk == null ? 'normal' : disk >= 90 ? 'danger' : disk >= 80 ? 'warn' : 'normal';
  const resLvl = [cpuLvl, memLvl, diskLvl].includes('danger')
    ? 'danger'
    : [cpuLvl, memLvl, diskLvl].includes('warn')
      ? 'warn'
      : 'normal';

  const egress = metrics?.egress ?? null;
  const ipStatus = egress?.status ?? 'pending';
  const ipLvl = ipStatus === 'danger' ? 'danger' : ipStatus === 'warn' ? 'warn' : 'normal';

  return { cpu, mem, disk, cpuLvl, memLvl, diskLvl, resLvl, egress, ipStatus, ipLvl };
}

function shortRegion(egress, t) {
  if (!egress || egress.status === 'pending') return t('system.egress_short_pending');
  if (egress.error && !egress.ip) return t('system.egress_short_err');
  return countryCode(egress.country_code) || t('system.egress_short_unknown');
}

function MonitorPopover({ anchorRef, placement = 'pane', onClose }) {
  const { t } = useTranslation();
  const { status, reload } = useStatus();
  const devices = useDevices();
  const { navigate } = useRouter();
  const popRef = useRef(null);
  const copyTimerRef = useRef(null);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const [pos, setPos] = useState(null);

  useEffect(() => () => clearTimeout(copyTimerRef.current), []);

  const metrics = useLiveMetrics(status?.metrics);
  const { cpu, mem, disk, cpuLvl, memLvl, diskLvl, egress, ipLvl } = computeLevels(metrics);
  const devId = devices?.selected ?? null;

  useEffect(() => {
    const updatePos = () => {
      const el = anchorRef?.current;
      if (!el) return;
      const r = el.getBoundingClientRect();
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      const w = Math.min(336, vw - 24);
      if (placement === 'mobile') {
        const top = Math.max(12, Math.min(r.bottom + 8, vh - 220));
        setPos({
          top,
          left: Math.max(12, Math.min(vw - w - 12, r.right - w)),
          maxHeight: Math.max(180, vh - top - 12),
        });
      } else if (placement === 'rail') {
        const bottom = Math.max(12, Math.min(vh - r.bottom, vh - 200));
        setPos({
          bottom,
          left: Math.min(vw - w - 12, r.right + 10),
          maxHeight: Math.max(180, vh - bottom - 12),
        });
      } else {
        const bottom = Math.max(12, Math.min(vh - r.top + 8, vh - 200));
        setPos({
          bottom,
          left: Math.max(12, Math.min(vw - w - 12, r.left)),
          maxHeight: Math.max(180, vh - bottom - 12),
        });
      }
    };
    updatePos();
    window.addEventListener('resize', updatePos);
    const onDown = (e) => {
      if (popRef.current?.contains(e.target) || anchorRef?.current?.contains(e.target)) return;
      onClose();
    };
    const onKey = (e) => {
      if (e.key === 'Escape') onClose();
    };
    document.addEventListener('pointerdown', onDown, true);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('resize', updatePos);
      document.removeEventListener('pointerdown', onDown, true);
      window.removeEventListener('keydown', onKey);
    };
  }, [anchorRef, placement, onClose]);

  const onRefresh = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await deviceApi(devId).post('/metrics/egress/refresh');
      reload?.();
    } catch {
      /* ignore */
    } finally {
      setBusy(false);
    }
  };

  const onCopy = () => {
    if (!egress?.ip) return;
    copyText(egress.ip);
    setCopied(true);
    clearTimeout(copyTimerRef.current);
    copyTimerRef.current = setTimeout(() => setCopied(false), 1400);
  };

  const code = countryCode(egress?.country_code);
  const ai = egress?.ai;
  const memSub =
    metrics?.mem_total > 0
      ? `${fmtBytes(metrics.mem_used)} / ${fmtBytes(metrics.mem_total)} (${fmtIntPct(mem)})`
      : fmtIntPct(mem);
  const diskSub =
    metrics?.disk_total > 0
      ? `${t('system.egress_disk_avail', { free: fmtBytes(metrics.disk_available) })} (${fmtIntPct(disk)})`
      : fmtIntPct(disk);

  return createPortal(
    <div
      ref={popRef}
      className="gmon-pop"
      role="dialog"
      aria-label={t(egress ? 'system.egress_pop_title' : 'system.egress_sec_res')}
      style={pos ?? { visibility: 'hidden' }}
    >
      <div className="gmon-pop-head">
        <span className="gmon-pop-title ellipsis">{status?.device_name || t('system.title')}</span>
        <span className="gmon-pop-actions">
          {egress && (
            <button
              type="button"
              className="gmon-icon-btn"
              onClick={onRefresh}
              disabled={busy}
              title={t('system.egress_refresh')}
              aria-label={t('system.egress_refresh')}
            >
              <RefreshCw size={13} className={busy ? 'gmon-spin' : ''} aria-hidden="true" />
            </button>
          )}
          <button
            type="button"
            className="gmon-icon-btn"
            onClick={onClose}
            title={t('action.close', { defaultValue: 'Close' })}
            aria-label={t('action.close', { defaultValue: 'Close' })}
          >
            <X size={13} aria-hidden="true" />
          </button>
        </span>
      </div>

      <div className="gmon-pop-body">
        <div className="gmon-sec">
          <div className="gmon-sec-head">
            <span>{t('system.egress_sec_res')}</span>
          </div>
          {[
            { key: 'cpu', label: t('system.cpu'), pct: cpu, sub: fmtIntPct(cpu), lvl: cpuLvl },
            { key: 'mem', label: t('system.memory'), pct: mem, sub: memSub, lvl: memLvl },
            {
              key: 'disk',
              label: `${t('system.disks')}${metrics?.disk_mount ? ` (${metrics.disk_mount})` : ''}`,
              pct: disk,
              sub: diskSub,
              lvl: diskLvl,
            },
          ].map((r) => (
            <div key={r.key} className="gmon-meter-row">
              <div className="gmon-meter-top">
                <span className="gmon-meter-label">{r.label}</span>
                <span className={`gmon-meter-val mono gmon-lvl-${r.lvl}`}>{r.sub}</span>
              </div>
              <div className="gmon-meter-track">
                <span
                  className={`gmon-meter-fill gmon-lvl-${r.lvl}`}
                  style={{ width: `${Math.min(100, Math.max(0, r.pct ?? 0))}%` }}
                />
              </div>
            </div>
          ))}
        </div>

        {egress && (
          <div className="gmon-sec">
            <div className="gmon-divider" />
            <div className="gmon-sec-head">
              <span>{t('system.egress_sec_ip')}</span>
              <span className="muted">{fmtRelative(egress?.checked_at, t)}</span>
            </div>

            {egress?.drifted && egress?.prev_ip && (
              <div className={`gmon-alert gmon-lvl-${ipLvl}`}>
                <AlertTriangle size={13} aria-hidden="true" />
                <span>
                  {t('system.egress_drift_banner', {
                    from: `${countryCode(egress.prev_country_code) || ''} ${egress.prev_ip}`.trim(),
                    to: `${code || ''} ${egress.ip || ''}`.trim(),
                  })}
                </span>
              </div>
            )}

            {egress?.v6_leak && (
              <div className="gmon-alert gmon-lvl-warn">
                <AlertTriangle size={13} aria-hidden="true" />
                <span>
                  {t('system.egress_v6_leak_banner', {
                    v4: code || '?',
                    v6: countryCode(egress.ipv6_country_code) || '?',
                  })}
                </span>
              </div>
            )}

            <div className="gmon-ip-box">
              <div className="gmon-ip-top">
                <span className="gmon-ip-addr mono">
                  {code ? <span className="gmon-country">{code}</span> : <Globe size={13} aria-hidden="true" />}
                  <span>{egress?.ip || (egress?.error ? t('system.egress_failed') : t('system.egress_checking'))}</span>
                </span>
                {egress?.ip && (
                  <button type="button" className="gmon-copy-btn" onClick={onCopy}>
                    {copied ? <Check size={11} aria-hidden="true" /> : <Copy size={11} aria-hidden="true" />}
                    <span>{copied ? t('action.copied', { defaultValue: '已复制' }) : t('action.copy', { defaultValue: '复制' })}</span>
                  </button>
                )}
              </div>
              {(egress?.city || egress?.country_code || egress?.asn || egress?.isp) && (
                <div className="gmon-ip-meta">
                  <span>{[egress?.city, code].filter(Boolean).join(', ')}</span>
                  {(egress?.asn || egress?.isp) && (
                    <span className="mono">{[egress?.asn, egress?.isp].filter(Boolean).join(' ')}</span>
                  )}
                  {egress?.usage_type && egress.usage_type !== 'unknown' && (
                    <span className={`gmon-tag gmon-tag-${egress.usage_type}`}>{usageLabel(egress.usage_type, t)}</span>
                  )}
                  {egress?.is_proxy && <span className="gmon-tag gmon-tag-warn">{t('system.egress_proxy_tag')}</span>}
                </div>
              )}
              <div className="gmon-ip-sub">
                <span className="ellipsis">
                  IPv6:{' '}
                  <span className={`mono ${egress?.v6_leak ? 'gmon-lvl-warn' : ''}`}>
                    {egress?.ipv6 || t('system.none')}
                  </span>
                </span>
                {egress?.cf_colo && <span className="mono muted">CF:{egress.cf_colo}</span>}
              </div>
            </div>

            {ai && (
              <AiResults ai={ai} />
            )}
          </div>
        )}
      </div>

      <div className="gmon-pop-foot">
        <span className="gmon-pop-hint">{t('system.egress_silent_hint')}</span>
        <button
          type="button"
          className="gmon-pop-link"
          onClick={() => {
            onClose();
            navigate('/system');
          }}
        >
          <span>{t('system.title')}</span>
          <ArrowRight size={13} aria-hidden="true" />
        </button>
      </div>
    </div>,
    document.body,
  );
}

/** 桌面端展开会话栏底部的全局微状态条（PaneFoot 正上方） */
export function GlobalMonitorBar() {
  const { t } = useTranslation();
  const { status } = useStatus();
  const [open, setOpen] = useState(false);
  const wrapRef = useRef(null);

  const metrics = useLiveMetrics(status?.metrics);
  if (!metrics) return null;
  const { cpu, mem, disk, cpuLvl, memLvl, diskLvl, resLvl, egress, ipLvl } = computeLevels(metrics);
  const code = countryCode(egress?.country_code);

  return (
    <div ref={wrapRef} className="gmon-bar">
      <button
        type="button"
        className={`gmon-res-btn gmon-pill-${resLvl}`}
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        title={`${t('system.cpu')} ${fmtIntPct(cpu)} · ${t('system.memory')} ${fmtIntPct(mem)} · ${t('system.disks')} ${fmtIntPct(disk)}`}
      >
        <span className={`gmon-m gmon-lvl-${cpuLvl}`}>
          <Cpu size={11} aria-hidden="true" />
          <span className="mono">{fmtIntPct(cpu)}</span>
        </span>
        <span className={`gmon-m gmon-lvl-${memLvl}`}>
          <MemoryStick size={11} aria-hidden="true" />
          <span className="mono">{fmtIntPct(mem)}</span>
        </span>
        <span className={`gmon-m gmon-lvl-${diskLvl}`}>
          <HardDrive size={11} aria-hidden="true" />
          <span className="mono">{fmtIntPct(disk)}</span>
        </span>
      </button>

      {egress && (
        <button
          type="button"
          className={`gmon-ip-btn gmon-pill-${ipLvl}`}
          onClick={() => setOpen((v) => !v)}
          aria-expanded={open}
          title={t('system.egress_chip_tip')}
        >
          {code ? <span className="gmon-country">{code}</span> : <Globe size={11} aria-hidden="true" />}
          {!code && <span className="gmon-ip-label">{shortRegion(egress, t)}</span>}
          <span className={`gmon-dot gmon-dot-${egress?.status ?? 'pending'}`} aria-hidden="true" />
        </button>
      )}

      {open && <MonitorPopover anchorRef={wrapRef} placement="pane" onClose={() => setOpen(false)} />}
    </div>
  );
}

/** 桌面端收起窄图标栏的 2 个紧凑图标（ConnChip 正上方） */
export function GlobalMonitorRail() {
  const { t } = useTranslation();
  const { status } = useStatus();
  const [open, setOpen] = useState(false);
  const wrapRef = useRef(null);

  const metrics = useLiveMetrics(status?.metrics);
  if (!metrics) return null;
  const { cpu, mem, disk, cpuLvl, memLvl, diskLvl, resLvl, egress, ipLvl } = computeLevels(metrics);
  const code = countryCode(egress?.country_code);
  const barH = (v) => `${Math.max(3, Math.round(((v ?? 0) / 100) * 14))}px`;

  return (
    <div ref={wrapRef} className="gmon-rail">
      <button
        type="button"
        className={`gmon-rail-btn gmon-pill-${resLvl}`}
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        title={`${t('system.cpu')} ${fmtIntPct(cpu)} · ${t('system.memory')} ${fmtIntPct(mem)} · ${t('system.disks')} ${fmtIntPct(disk)}`}
      >
        <span className="gmon-rail-bars" aria-hidden="true">
          <i className={`gmon-lvl-${cpuLvl}`} style={{ height: barH(cpu) }} />
          <i className={`gmon-lvl-${memLvl}`} style={{ height: barH(mem) }} />
          <i className={`gmon-lvl-${diskLvl}`} style={{ height: barH(disk) }} />
        </span>
      </button>
      {egress && (
        <button
          type="button"
          className={`gmon-rail-btn gmon-rail-ip gmon-pill-${ipLvl}`}
          onClick={() => setOpen((v) => !v)}
          aria-expanded={open}
          title={`${t('system.egress_sec_ip')}: ${shortRegion(egress, t)}`}
        >
          {code ? <span className="gmon-country">{code}</span> : <Globe size={14} aria-hidden="true" />}
          <span className={`gmon-dot gmon-rail-dot gmon-dot-${egress?.status ?? 'pending'}`} aria-hidden="true" />
        </button>
      )}
      {open && <MonitorPopover anchorRef={wrapRef} placement="rail" onClose={() => setOpen(false)} />}
    </div>
  );
}

/** 手机端 topbar-console 里的单一紧凑状态胶囊 */
export function GlobalMonitorMobile() {
  const { t } = useTranslation();
  const { status } = useStatus();
  const [open, setOpen] = useState(false);
  useLayer(open && Boolean(status?.metrics), () => setOpen(false));
  const btnRef = useRef(null);

  const metrics = useLiveMetrics(status?.metrics);
  if (!metrics) return null;
  const { resLvl, egress, ipLvl } = computeLevels(metrics);
  const worst = [resLvl, ipLvl].includes('danger') ? 'danger' : [resLvl, ipLvl].includes('warn') ? 'warn' : 'normal';
  const code = countryCode(egress?.country_code);

  return (
    <>
      <button
        ref={btnRef}
        type="button"
        className={`gmon-mob-btn gmon-pill-${worst}`}
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        aria-label={t(egress ? 'system.egress_pop_title' : 'system.egress_sec_res')}
      >
        {!egress ? <Cpu size={12} aria-hidden="true" /> : code ? <span className="gmon-country">{code}</span> : <Globe size={12} aria-hidden="true" />}
        <span className={`gmon-dot gmon-dot-${resLvl === 'normal' ? 'muted' : resLvl}`} aria-hidden="true" />
        {egress && <span className={`gmon-dot gmon-dot-${egress.status ?? 'pending'}`} aria-hidden="true" />}
      </button>
      {open && <MonitorPopover anchorRef={btnRef} placement="mobile" onClose={() => setOpen(false)} />}
    </>
  );
}

/** `/system` 页面新增的出口 IP 监控详情卡（不影响系统页原有任何模块） */
export function EgressIpCard({ devId, onSummary }) {
  const { status, reload } = useStatus();
  const enabled = status?.settings?.egress_ip_enabled === true;
  const { busy: saving, error, run } = useAction();
  const toggle = (next) => run(async () => {
    await deviceApi(devId).put('/settings', { egress_ip_enabled: next });
    await reload();
  });
  const { t } = useTranslation();
  const [loadError, setLoadError] = useState(null);
  const seq = useRef(0);
  const [data, setData] = useState(null);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef(null);

  useEffect(() => () => clearTimeout(copyTimerRef.current), []);

  useEffect(() => {
    setData(null);
    setLoadError(null);
    seq.current++;
    if (!enabled) return;
    let alive = true;
    const load = () => {
      const ticket = seq.current;
      deviceApi(devId)
        .get('/metrics/egress')
        .then(d => {
          if (alive && ticket === seq.current) {
            setData(d);
            setLoadError(null);
          }
        })
        .catch(e => { if (alive && ticket === seq.current) setLoadError(e); });
    };
    load();
    const id = setInterval(load, 15000);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, [devId, enabled]);

  const refresh = async () => {
    if (busy) return;
    setBusy(true);
    const ticket = ++seq.current;
    try {
      const d = await deviceApi(devId).post('/metrics/egress/refresh');
      if (ticket === seq.current) {
        setData(d);
        setLoadError(null);
      }
    } catch (e) {
      if (ticket === seq.current) setLoadError(e);
    } finally {
      seq.current++;
      setBusy(false);
    }
  };

  const cur = data?.current;
  const history = data?.history ?? [];
  const code = countryCode(cur?.country_code);
  const ai = cur?.ai;
  const summary = !enabled ? t('system.sb_ip_off') : loadError ? t('system.egress_short_err')
    : cur?.v6_leak || cur?.drifted ? t('system.egress_short_err') : cur?.ip || shortRegion(cur, t);
  useEffect(() => { onSummary?.(summary); }, [summary, onSummary]);

  return (
    <Card
      id="sys-egress" tabIndex={-1}
      title={t('system.egress_card_title')}
      sub={t('system.egress_toggle_hint')}
      actions={
        <>
          {enabled && (
            <Button
              variant="secondary"
              className="btn-sm"
              icon={RefreshCw}
              busy={busy || data?.checking}
              onClick={refresh}
            >
              {busy || data?.checking ? t('system.egress_checking') : t('system.egress_refresh')}
            </Button>
          )}
          <Switch checked={enabled} disabled={saving || typeof status?.settings?.egress_ip_enabled !== 'boolean'}
            onChange={toggle} label={t('system.egress_card_title')} />
        </>
      }
    >
      <ErrorNote error={error || loadError} />
      {!enabled || (loadError && !cur) ? null : !cur || cur.checked_at === 0 ? (
        <p className="muted small">{t('system.egress_warming')}</p>
      ) : (
        <div className="egress-card">
          <div className="egress-meta-line small muted">
            <span>{t('system.egress_last_check', { when: fmtRelative(cur.checked_at, t) })}</span>
            {cur.cf_colo && <span className="mono">· CF:{cur.cf_colo}</span>}
            {cur.usage_type && cur.usage_type !== 'unknown' && (
              <span className={`gmon-tag gmon-tag-${cur.usage_type}`}>{usageLabel(cur.usage_type, t)}</span>
            )}
            {(cur.is_proxy || cur.is_vpn || cur.is_tor) && (
              <span className="gmon-tag gmon-tag-warn">{t('system.egress_proxy_tag')}</span>
            )}
          </div>

          {cur.drifted && cur.prev_ip && (
            <div className={`gmon-alert gmon-lvl-${data?.status === 'danger' ? 'danger' : 'warn'}`}>
              <AlertTriangle size={14} aria-hidden="true" />
              <span>
                {t('system.egress_drift_banner', {
                  from: `${countryCode(cur.prev_country_code) || ''} ${cur.prev_ip}`.trim(),
                  to: `${code || ''} ${cur.ip || ''}`.trim(),
                })}
              </span>
            </div>
          )}

          {cur.v6_leak && (
            <div className="gmon-alert gmon-lvl-warn">
              <AlertTriangle size={14} aria-hidden="true" />
              <span>
                {t('system.egress_v6_leak_banner', {
                  v4: code || '?',
                  v6: countryCode(cur.ipv6_country_code) || '?',
                })}
              </span>
            </div>
          )}

          <div className="egress-grid">
            <div className="egress-cell">
              <div className="small muted">{t('system.egress_ipv4')}</div>
              <div className="egress-ip-line">
                <span className="mono egress-ip-big">
                  {code && <span className="gmon-country">{code}</span>}
                  {cur.ip || t('system.egress_failed')}
                </span>
                {cur.ip && (
                  <button
                    type="button"
                    className="gmon-copy-btn"
                    onClick={() => {
                      copyText(cur.ip);
                      setCopied(true);
                      clearTimeout(copyTimerRef.current);
                      copyTimerRef.current = setTimeout(() => setCopied(false), 1400);
                    }}
                  >
                    {copied ? <Check size={12} aria-hidden="true" /> : <Copy size={12} aria-hidden="true" />}
                    <span>{copied ? t('action.copied', { defaultValue: '已复制' }) : t('action.copy', { defaultValue: '复制' })}</span>
                  </button>
                )}
              </div>
              <div className="small muted">
                {[cur.city, cur.region, code?.startsWith('CN-') ? code : cur.country || code].filter(Boolean).join(', ')}
                {(cur.asn || cur.isp) && ` · ${[cur.asn, cur.isp].filter(Boolean).join(' ')}`}
              </div>
            </div>

            <div className="egress-cell">
              <div className="small muted">{t('system.egress_ipv6')}</div>
              <div className="egress-ip-line">
                <span className={`mono egress-ip-big ${cur.v6_leak ? 'gmon-lvl-warn' : ''}`}>
                  {cur.ipv6 || t('system.none')}
                </span>
                {cur.ipv6_country_code && <span className="mono small muted">{countryCode(cur.ipv6_country_code)}</span>}
              </div>
              <div className="small muted">
                {cur.ipv6
                  ? cur.v6_leak
                    ? t('system.egress_v6_mismatch')
                    : t('system.egress_v6_match')
                  : t('system.egress_v6_none')}
              </div>
            </div>
          </div>

          {ai && (
            <div className="egress-ai">
              <div className="small muted">{t('system.egress_ai_title')}</div>
              <AiResults ai={ai} />
              <div className="small muted">{t('system.egress_ai_disclaimer')}</div>
            </div>
          )}

          {history.length > 0 && (
            <details className="egress-hist">
              <summary>{t('system.egress_history_title')} · {Math.min(history.length, 6)}</summary>
              <div className="egress-hist-list">
                {history.slice(0, 6).map((h, idx) => (
                  <div key={`${h.t}-${idx}`} className="egress-hist-item">
                    <span className={`gmon-dot gmon-dot-${h.level}`} aria-hidden="true" />
                    <div className="egress-hist-body">
                      <div className="egress-hist-top">
                        <span className="mono small">
                          {h.prev_ip ? `${countryCode(h.prev_country) || ''} ${h.prev_ip} → ` : ''}
                          {`${countryCode(h.country_code) || ''} ${h.ip || ''}`.trim() || h.kind}
                        </span>
                        <span className="small muted">{fmtClock(h.t)}</span>
                      </div>
                      <div className="small muted">
                        {h.kind === 'v6_leak'
                          ? h.note?.replace(/(IPv[46]\()([A-Z]{2})\)/g, (_, prefix, raw) => `${prefix}${countryCode(raw)})`)
                          : h.note}
                      </div>
                    </div>
                  </div>
                ))}
              </div>
            </details>
          )}
        </div>
      )}
    </Card>
  );
}
