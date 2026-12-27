// 检查更新、小补丁零重启热更新、大版本预下载与安全回退。
// - 双轨更新架构：
//   1. 小补丁热更新（Hot Patch）：只含管理台/终端静态资源与注入脚本，体积 ~1MB，在内存中秒级原子热切换、零重启、
//      不断开终端与 AI 任务，内置自愈看门狗（挂载自动 ACK，启动报错自动回退）与一键热回退内置界面。
//   2. 大版本发版（Major Release）：完整客户端二进制升级，后台静默预下载 + HTTP Range 断点续传 + SHA-256 校验 +
//      四阶段进度管线 + Linux 多版本安全回退。
import { consoleHost } from './consoleHost.js';
import { ArrowRight, Check, CheckCircle2, Clock, Download, History, Layers, RefreshCw, RotateCcw, ShieldCheck, Sparkles, X, Zap } from 'lucide-react';
import { createContext, useContext, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useStatus, webUrl } from '../App.jsx';
import { api } from './api.js';
import { deviceName, useDevices } from './devices.jsx';
import { errorText } from './i18n.js';
import { formatTime } from './time.js';
import { Button, ErrorNote, Modal, More, Note, Row, Seg, Switch, useAction, useConfirm, useToast } from './ui.jsx';
import {
  fmtBytes,
  fmtDuration,
  fmtEta,
  fmtSpeed,
  isActiveJob,
  isPatchJob,
  needsPatchReload,
  parseInline,
  parseReleaseNotes,
  patchStageIndex,
  shortPatchTag,
  stageIndex,
} from './updateHelpers.js';

/** 重启超过这么久还没换成新版本：提示刷新页面看看（可能新版本没能自己启动） */
const SLOW_RESTART_MS = 60_000;

/** 当前浏览器标签实际加载的 HTML/JS 所属的热补丁 id（由后端注入 `<meta name="ll-patch">`；内置界面为空串）。 */
export function getLoadedPatchId() {
  if (typeof document === 'undefined') return '';
  return document.querySelector('meta[name="ll-patch"]')?.getAttribute('content')?.trim() || '';
}

const CLOSED_KEY = 'looklook.update-closed';
function closedSet() {
  try {
    return new Set(JSON.parse(localStorage.getItem(CLOSED_KEY) || '[]'));
  } catch {
    return new Set();
  }
}
function markClosed(key) {
  try {
    localStorage.setItem(CLOSED_KEY, JSON.stringify([...closedSet(), key].slice(-20)));
  } catch {
    /* 隐私模式等存不了：只靠服务端 */
  }
  window.dispatchEvent(new Event(CLOSED_KEY));
}
function useClosed() {
  const [, bump] = useState(0);
  useEffect(() => {
    const on = () => bump((n) => n + 1);
    window.addEventListener(CLOSED_KEY, on);
    window.addEventListener('storage', on);
    return () => {
      window.removeEventListener(CLOSED_KEY, on);
      window.removeEventListener('storage', on);
    };
  }, []);
}

/** 要不要提醒（角标、横幅）：有待刷新的热补丁、可用热补丁、或可用大版本更新。 */
export function shouldRemind(u) {
  if (!u || consoleHost.openClassic) return false;
  if (needsPatchReload(getLoadedPatchId(), u.patch?.active)) return true;
  const patchLatest = u.patch?.latest;
  const patchAvail = Boolean(u.patch?.available && patchLatest?.id && (patchLatest.required || (!u.patch.dismissed && !closedSet().has(`dismiss:${patchLatest.id}`))));
  const coreAvail = Boolean(u.available && (u.required || (!u.dismissed && !closedSet().has(`dismiss:${u.version}`))));
  return patchAvail || coreAvail;
}

async function dismissVersion(version, toast, t) {
  markClosed(`dismiss:${version}`);
  await api.post('/update/dismiss', { version }).catch((e) => toast?.(errorText(t, e), 'error'));
}

function DeviceLabel() {
  const { t } = useTranslation();
  const devices = useDevices();
  if (!devices.multi) return null;
  const d = devices.byId(devices.selected);
  return d ? <b>{t('update.on_device', { name: deviceName(t, d) })}</b> : null;
}

const DialogCtx = createContext(() => {});

/** 打开更新弹窗：`const openUpdate = useUpdateDialog(); openUpdate()` */
export function useUpdateDialog() {
  return useContext(DialogCtx);
}

/**
 * 热补丁启动健康看门狗：
 * - 页面从新热补丁挂载稳定（800ms 无未捕获异常）后自动上报 `/api/update/patch/ack`；
 * - 若未确认前发生致命脚本错误，立即上报 `/api/update/patch/fail` 触发服务端回退并刷新页面恢复。
 */
function usePatchGuard() {
  const { status, reload } = useStatus();
  const ackedRef = useRef('');
  const failedRef = useRef(false);
  const loaded = getLoadedPatchId();
  const active = status.update?.patch?.active || '';
  const verified = Boolean(status.update?.patch?.verified);

  useEffect(() => {
    if (!loaded || loaded !== active || verified || ackedRef.current === loaded) return undefined;
    let cancelled = false;
    const reportCrash = (reason) => {
      if (failedRef.current || cancelled) return;
      failedRef.current = true;
      api
        .post('/update/patch/fail', { id: loaded, reason: String(reason || 'boot error').slice(0, 200) })
        .catch(() => {})
        .finally(() => window.location.reload());
    };
    const onError = (ev) => reportCrash(ev?.message || ev?.error?.message || 'window error');
    const onRejection = (ev) => reportCrash(ev?.reason?.message || ev?.reason || 'unhandled rejection');
    window.addEventListener('error', onError);
    window.addEventListener('unhandledrejection', onRejection);

    const timer = setTimeout(() => {
      if (cancelled || failedRef.current) return;
      ackedRef.current = loaded;
      api
        .post('/update/patch/ack', { id: loaded })
        .then(() => reload())
        .catch(() => {
          ackedRef.current = '';
        });
    }, 800);

    return () => {
      cancelled = true;
      clearTimeout(timer);
      window.removeEventListener('error', onError);
      window.removeEventListener('unhandledrejection', onRejection);
    };
  }, [loaded, active, verified]);
}

export function UpdateProvider({ children }) {
  // The independent bundle cannot verify or roll back classic UI patches.
  if (consoleHost.openClassic) return <DialogCtx.Provider value={consoleHost.openClassic}>{children}</DialogCtx.Provider>;
  return <ClassicUpdater>{children}</ClassicUpdater>;
}

function ClassicUpdater({ children }) {
  const [open, setOpen] = useState(false);
  usePatchGuard();
  useUpdateProgress();
  return (
    <DialogCtx.Provider value={() => setOpen(true)}>
      {children}
      <UpdateDialog open={open} onClose={() => setOpen(false)} />
    </DialogCtx.Provider>
  );
}

/** 渲染结构化 Markdown 更新说明（标题、列表、粗体、行内代码）。 */
function ReleaseNotes({ notes }) {
  const blocks = parseReleaseNotes(notes);
  if (!blocks.length) return null;
  const renderInline = (text) =>
    parseInline(text).map((tok, i) => {
      if (tok.type === 'bold') return <strong key={i}>{tok.value}</strong>;
      if (tok.type === 'code') return <code key={i}>{tok.value}</code>;
      return tok.value;
    });
  return (
    <div className="update-notes">
      {blocks.map((b, i) => {
        if (b.type === 'heading') {
          return (
            <h4 key={i} className="update-notes-h">
              {renderInline(b.text)}
            </h4>
          );
        }
        if (b.type === 'list') {
          return (
            <ul key={i} className="update-notes-list">
              {b.items.map((item, j) => (
                <li key={j}>{renderInline(item)}</li>
              ))}
            </ul>
          );
        }
        return (
          <p key={i} className="update-notes-p">
            {renderInline(b.text)}
          </p>
        );
      })}
    </div>
  );
}

/** 可视化阶段管线：小补丁 3 阶段（下载 → 校验 → 热切换，无重启）；大版本 4 阶段（下载 → 校验 → 安装 → 重启）。 */
function StageStepper({ job }) {
  const { t } = useTranslation();
  const patchMode = isPatchJob(job);
  const idx = patchMode ? patchStageIndex(job.state) : stageIndex(job.state);
  if (idx < 0) return null;
  const steps = patchMode
    ? [t('update.stage_download'), t('update.stage_verify'), t('update.stage_hotswap')]
    : [t('update.stage_download'), t('update.stage_verify'), t('update.stage_install'), t('update.stage_restart')];
  return (
    <ol className={`update-stepper ${patchMode ? 'is-patch' : ''}`} aria-hidden="true">
      {steps.map((label, i) => {
        const done = i < idx;
        const active = i === idx;
        return (
          <li key={label} className={done ? 'is-done' : active ? 'is-active' : ''}>
            <span className="update-step-dot">{done ? <Check size={11} /> : i + 1}</span>
            <span className="update-step-label">{label}</span>
          </li>
        );
      })}
    </ol>
  );
}

/** 追踪重启阶段已等待秒数，并在超过阈值后给出刷新提示。 */
function useRestartTimer(job) {
  const [elapsed, setElapsed] = useState(0);
  const restarting = job.state === 'restarting';
  useEffect(() => {
    setElapsed(0);
    if (!restarting) return undefined;
    const start = Date.now();
    const id = setInterval(() => {
      setElapsed(Math.floor((Date.now() - start) / 1000));
    }, 1000);
    return () => clearInterval(id);
  }, [restarting]);
  return { elapsed, slow: restarting && elapsed * 1000 >= SLOW_RESTART_MS };
}

/** 进度的一句话：支持下载速度、ETA、重试次数、多阶段文案。 */
function progressText(t, i18n, job, restartElapsed = 0) {
  const isEn = i18n.language?.startsWith('en');
  if (job.state === 'downloading') {
    const pct = job.total ? Math.min(100, Math.round((job.done / job.total) * 100)) : null;
    const parts = [t('update.downloading', { done: fmtBytes(job.done) || '0 KB', total: fmtBytes(job.total) || '?' })];
    if (pct != null) parts.push(`${pct}%`);
    const spd = fmtSpeed(job.speed_bps);
    if (spd) parts.push(spd);
    const eta = fmtEta(job.eta_seconds, isEn);
    if (eta) parts.push(eta);
    if (job.attempt > 1) parts.push(t('update.downloading_retry', { attempt: job.attempt }));
    return parts.join(' · ');
  }
  if (job.state === 'rolling_back') {
    return t('update.rolling_back', { version: job.version || '' });
  }
  if (job.state === 'restarting' && restartElapsed >= 3) {
    return t('update.restarting_elapsed', { sec: restartElapsed });
  }
  return t(`update.${job.state}`);
}

function Progress({ job, restartElapsed = 0 }) {
  const { t, i18n } = useTranslation();
  const pct = job.state === 'downloading' && job.total ? Math.min(100, Math.round((job.done / job.total) * 100)) : null;
  const label = progressText(t, i18n, job, restartElapsed);
  return (
    <div className="update-progress" role="status" aria-live="polite">
      <StageStepper job={job} />
      <div className="update-bar" data-indeterminate={pct == null || undefined}>
        <span style={pct == null ? undefined : { width: `${pct}%` }} />
      </div>
      <p className="small muted update-progress-text">{label}</p>
    </div>
  );
}

/**
 * 更新进行中：高频刷新进度；
 * - 大版本更新：重启后版本号变了即自动刷新；
 * - 小补丁热更新：热切换完成后不重启进程，检测到激活补丁变化立即 0.3 秒平滑刷新页面。
 */
function useUpdateProgress() {
  const { status, reload } = useStatus();
  const job = status.update?.job;
  const active = isActiveJob(job?.state);
  const patchMode = isPatchJob(job);
  const isBg = job?.state === 'downloading' && job?.background;
  useEffect(() => {
    if (!active) return undefined;
    const fromVer = status.version;
    const fromPatch = status.update?.patch?.active || '';
    const id = setInterval(async () => {
      try {
        const s = await api.get('/status');
        if (s.version !== fromVer) {
          window.location.reload();
          return;
        }
        const nextPatch = s.update?.patch?.active || '';
        const nextState = s.update?.job?.state;
        // 用户主动触发的热更新完成后立即平滑刷新；后台静默热更新留给顶部横幅由用户按需刷新，绝不打断编辑
        if (patchMode && !isBg && nextPatch !== fromPatch && !isActiveJob(nextState)) {
          window.location.reload();
          return;
        }
        reload();
      } catch {
        /* 正在重启 */
      }
    }, patchMode ? 350 : 1000);
    return () => clearInterval(id);
  }, [active, patchMode, isBg]);
}

function UpdateDialog({ open, onClose }) {
  const { t, i18n } = useTranslation();
  const { status, reload } = useStatus();
  const { busy, error, setError, run } = useAction();
  const u = status.update ?? {};
  const patch = u.patch ?? {};
  const patchLatest = patch.latest;
  const patchAvail = Boolean(patch.available && patchLatest?.id);
  const patchReload = needsPatchReload(getLoadedPatchId(), patch.active);
  const coreAvail = Boolean(u.available);
  const job = u.job ?? { state: 'idle' };
  const active = isActiveJob(job.state);
  const staged = Boolean(u.staged?.version && u.staged.version === u.version);
  const pkgSize = fmtBytes(u.staged?.size_bytes || u.package_size);
  const patchSize = fmtBytes(patchLatest?.size_bytes);
  const { elapsed, slow } = useRestartTimer(job);

  // 打开时查一次，拿到当前语言的更新说明
  useEffect(() => {
    if (!open) return;
    setError(null);
    run(() => api.get(`/update?locale=${i18n.language}`)).then((r) => r && reload());
  }, [open]);

  const applyPatch = () => run(() => api.post('/update/patch/apply')).then((r) => r && reload());
  const installCore = () => run(() => api.post('/update/install')).then((r) => r && reload());
  const prefetch = () => run(() => api.post('/update/download')).then((r) => r && reload());
  const cancel = () => run(() => api.post('/update/cancel')).then((r) => r && reload());
  const later = async () => {
    if (patchAvail && !patchLatest.required) await dismissVersion(patchLatest.id);
    if (coreAvail && !u.required && u.version) await dismissVersion(u.version);
    reload();
    onClose();
  };

  const hasAny = patchAvail || coreAvail || patchReload;
  const currentPatchTag = shortPatchTag(patch.active, u.current);

  return (
    <Modal open={open} onClose={onClose} title={t('update.title')}>
      {!hasAny && !active ? (
        <>
          <Note kind={u.check_error ? 'warn' : 'ok'}>
            {u.check_error
              ? t('update.check_failed')
              : patch.active
                ? t('update.latest_with_patch', { version: u.current, patch: currentPatchTag || patch.active })
                : t('update.latest', { version: u.current })}
          </Note>
          {u.checked_at && <p className="small muted">{t('update.checked_at', { when: formatTime(u.checked_at) })}</p>}
        </>
      ) : (
        <div className="update-tiers">
          {patchReload && !active && (
            <div className="update-tier-card update-tier-patch">
              <div className="update-versions">
                <span className="badge badge-ok">
                  <Zap size={12} aria-hidden="true" /> {t('update.patch_zero_restart_badge')}
                </span>
                {patch.active && <b className="mono">{patch.active}</b>}
              </div>
              <p className="small muted">
                {patch.active ? t('update.patch_reload_banner', { id: patch.active }) : t('update.patch_reload_builtin_banner')}
              </p>
              <div className="update-tier-actions">
                <Button icon={RefreshCw} onClick={() => window.location.reload()}>
                  {t('update.patch_reload_now')}
                </Button>
              </div>
            </div>
          )}

          {patchAvail && (
            <div className="update-tier-card update-tier-patch">
              <div className="update-versions">
                <span className="badge badge-ok">
                  <Zap size={12} aria-hidden="true" /> {t('update.patch_zero_restart_badge')}
                </span>
                {patchLatest.required && <span className="badge badge-warn">{t('update.required_badge')}</span>}
              </div>
              <div className="update-versions">
                <span className="mono">{patch.active || u.current}</span>
                <ArrowRight size={16} aria-hidden="true" />
                <b className="mono">{patchLatest.id}</b>
              </div>
              <div className="update-meta small muted">
                {patchLatest.published_at && <span>{t('update.published', { when: formatTime(patchLatest.published_at) })}</span>}
                {patchSize && <span>{patchSize}</span>}
                {patchLatest.files_count > 0 && <span>{t('update.patch_files_count', { count: patchLatest.files_count })}</span>}
              </div>
              <ReleaseNotes notes={patchLatest.notes} />
              <p className="small muted">{t('update.patch_keeps_tasks')}</p>
              {!active && (
                <div className="update-tier-actions">
                  <Button icon={Zap} busy={busy} onClick={applyPatch}>
                    {t('update.patch_apply_now')}
                  </Button>
                </div>
              )}
            </div>
          )}

          {coreAvail && (
            <div className="update-tier-card update-tier-major">
              <div className="update-versions">
                <span className="badge">
                  <Layers size={12} aria-hidden="true" /> {t('update.major_release_badge')}
                </span>
                {staged && (
                  <span className="badge badge-ok">
                    <Zap size={12} aria-hidden="true" /> {t('update.staged_badge')}
                  </span>
                )}
                {u.required && <span className="badge badge-warn">{t('update.required_badge')}</span>}
              </div>
              <div className="update-versions">
                <span className="mono">{u.current}</span>
                <ArrowRight size={16} aria-hidden="true" />
                <b className="mono">{u.version}</b>
              </div>
              <div className="update-meta small muted">
                {u.published_at && <span>{t('update.published', { when: formatTime(u.published_at) })}</span>}
                {pkgSize && <span>{t('update.size_label', { size: pkgSize })}</span>}
              </div>
              <ReleaseNotes notes={u.notes} />
              {!active &&
                (!u.can_install ? (
                  <Note>{t(`update.manual.${u.cannot_reason ?? 'unsupported'}`)}</Note>
                ) : staged ? (
                  <Note kind="ok">{t('update.keeps_tasks_staged')}</Note>
                ) : (
                  <>
                    <p className="small muted">{t('update.keeps_tasks')}</p>
                    {u.auto && <p className="small muted">{t('update.auto_pending')}</p>}
                  </>
                ))}
            </div>
          )}

          {job.state === 'failed' && (
            <Note kind="error">{errorText(t, { code: job.code, params: { detail: job.detail } })}</Note>
          )}
          {active && (
            <>
              <Progress job={job} restartElapsed={elapsed} />
              <p className="small muted">{job.state === 'downloading' ? t('update.cancel_hint') : t('update.background_hint')}</p>
              {slow && <Note kind="warn">{t('update.slow_restart')}</Note>}
            </>
          )}
        </div>
      )}
      <ErrorNote error={error} />
      <div className="modal-actions">
        {!hasAny && !active ? (
          <>
            <Button variant="ghost" onClick={onClose}>
              {t('action.close')}
            </Button>
            <Button variant="secondary" icon={RefreshCw} busy={busy} onClick={() => run(() => api.get(`/update?locale=${i18n.language}`)).then((r) => r && reload())}>
              {t('settings.check_update')}
            </Button>
          </>
        ) : active ? (
          <>
            {job.state === 'downloading' && (
              <Button variant="ghost" busy={busy} onClick={cancel}>
                {t('update.cancel_download')}
              </Button>
            )}
            {slow && (
              <Button variant="secondary" icon={RefreshCw} onClick={() => window.location.reload()}>
                {t('update.reload_page')}
              </Button>
            )}
            <Button variant="ghost" onClick={onClose}>
              {t('update.background')}
            </Button>
          </>
        ) : (
          <>
            <Button variant="ghost" onClick={later}>
              {t(u.required || patchLatest?.required ? 'action.close' : 'update.later')}
            </Button>
            {coreAvail &&
              (u.can_install ? (
                <>
                  {!staged && (
                    <Button variant="secondary" busy={busy} onClick={prefetch}>
                      {t('update.download_background')}
                    </Button>
                  )}
                  <Button icon={staged ? Zap : Download} busy={busy} onClick={installCore}>
                    {t(staged ? 'update.restart_to_update' : job.state === 'failed' ? 'update.retry' : 'update.install')}
                  </Button>
                </>
              ) : (
                <a className="btn btn-primary" href={webUrl(status, '/download')} target="_blank" rel="noopener noreferrer">
                  <Download size={18} aria-hidden="true" />
                  {t('gate.download')}
                </a>
              ))}
          </>
        )}
      </div>
    </Modal>
  );
}

/** 顶部横幅：更新进度 / 热补丁待刷新 / 发现小补丁秒级热更新 / 大版本预下载就绪 / 发现大版本。 */
export function UpdateBanner() {
  const { t, i18n } = useTranslation();
  const { status, reload } = useStatus();
  const toast = useToast();
  const { busy, run } = useAction();
  useClosed();
  const openUpdate = useUpdateDialog();
  const u = status.update;
  const patch = u?.patch;
  const job = u?.job ?? { state: 'idle' };
  const { elapsed, slow } = useRestartTimer(job);

  if (isActiveJob(job.state)) {
    const patchJob = isPatchJob(job);
    const isBg = job.state === 'downloading' && job.background;
    const prefix = patchJob
      ? t('update.banner_patch_progress', { version: job.version || patch?.latest?.id || '' })
      : isBg
        ? t('update.banner_bg_downloading', { version: job.version || u.version || '' })
        : t('update.banner_progress', { version: job.version || u.version || '' });
    return (
      <div className={`banner ${patchJob ? 'banner-ok' : 'banner-info'}`} role="status" aria-live="polite">
        <RefreshCw size={18} aria-hidden="true" className="spin" style={{ flex: 'none' }} />
        <span className="grow">
          <DeviceLabel />
          {prefix} · {progressText(t, i18n, job, elapsed)}
          {slow && <span style={{ display: 'block' }}>{t('update.slow_restart')}</span>}
        </span>
        <span className="banner-actions">
          {slow ? (
            <Button variant="ghost" onClick={() => window.location.reload()}>
              {t('update.reload_page')}
            </Button>
          ) : (
            <Button variant="ghost" onClick={openUpdate}>
              {t('update.view')}
            </Button>
          )}
        </span>
      </div>
    );
  }
  if (!shouldRemind(u)) return null;

  // 1. 后台已完成热补丁切换或热回退：0 重启，点一下 0.2s 刷新立即生效
  if (needsPatchReload(getLoadedPatchId(), patch?.active)) {
    return (
      <div className="banner banner-ok" role="status">
        <Zap size={18} aria-hidden="true" style={{ flex: 'none', marginTop: 2 }} />
        <span className="grow">
          <DeviceLabel />
          {patch?.active ? t('update.patch_reload_banner', { id: patch.active }) : t('update.patch_reload_builtin_banner')}
        </span>
        <span className="banner-actions">
          <Button size="sm" icon={RefreshCw} onClick={() => window.location.reload()}>
            {t('update.patch_reload_now')}
          </Button>
        </span>
      </div>
    );
  }

  // 2. 发现小补丁热更新（零重启一键热切换）
  const patchLatest = patch?.latest;
  const patchAvail = Boolean(
    patch?.available &&
      patchLatest?.id &&
      (patchLatest.required || (!patch.dismissed && !closedSet().has(`dismiss:${patchLatest.id}`))),
  );
  if (patchAvail && !u.available) {
    const sz = fmtBytes(patchLatest.size_bytes);
    const applyPatchNow = () =>
      run(() => api.post('/update/patch/apply'))
        .then((r) => r && reload())
        .catch((e) => toast(errorText(t, e), 'error'));
    const dismissPatch = async () => {
      await dismissVersion(patchLatest.id, toast, t);
      reload();
    };
    return (
      <div className="banner banner-ok">
        <Zap size={18} aria-hidden="true" style={{ flex: 'none', marginTop: 2 }} />
        <span className="grow">
          <DeviceLabel />
          {t('update.patch_available_banner', { id: patchLatest.id, size: sz ? ` (${sz})` : '' })}
        </span>
        <span className="banner-actions">
          <Button variant="ghost" onClick={openUpdate}>
            {t('update.whats_new')}
          </Button>
          <Button size="sm" icon={Zap} busy={busy} onClick={applyPatchNow}>
            {t('update.patch_apply_now')}
          </Button>
        </span>
        {!patchLatest.required && (
          <button type="button" className="btn btn-plain btn-icon banner-x" onClick={dismissPatch} aria-label={t('update.dismiss')} title={t('update.dismiss')}>
            <X size={18} />
          </button>
        )}
      </div>
    );
  }

  // 3. 大版本发版更新（预下载就绪一键重启 / 发现新大版本）
  const staged = Boolean(u.staged?.version && u.staged.version === u.version && u.can_install);
  const dismiss = async () => {
    await dismissVersion(u.version, toast, t);
    reload();
  };
  const quickRestart = () =>
    run(() => api.post('/update/install'))
      .then((r) => r && reload())
      .catch((e) => toast(errorText(t, e), 'error'));

  return (
    <div className={`banner ${u.required ? 'banner-warn' : staged ? 'banner-ok' : 'banner-info'}`}>
      {staged ? (
        <Zap size={18} aria-hidden="true" style={{ flex: 'none', marginTop: 2 }} />
      ) : (
        <Sparkles size={18} aria-hidden="true" style={{ flex: 'none', marginTop: 2 }} />
      )}
      <span className="grow">
        <DeviceLabel />
        {staged
          ? t('update.banner_staged', { version: u.version })
          : t(u.required ? 'gate.update_required' : 'gate.update', { version: u.version })}
      </span>
      <span className="banner-actions">
        {staged ? (
          <>
            <Button variant="ghost" onClick={openUpdate}>
              {t('update.whats_new')}
            </Button>
            <Button size="sm" icon={Zap} busy={busy} onClick={quickRestart}>
              {t('update.restart_to_update')}
            </Button>
          </>
        ) : (
          <Button variant="ghost" onClick={openUpdate}>
            {t('update.view')}
          </Button>
        )}
      </span>
      {!u.required && (
        <button type="button" className="btn btn-plain btn-icon banner-x" onClick={dismiss} aria-label={t('update.dismiss')} title={t('update.dismiss')}>
          <X size={18} />
        </button>
      )}
    </div>
  );
}

/** 更新完成后的提示（支持大版本更新与小补丁热更新），× 关掉后不再出现。 */
export function JustUpdatedBanner() {
  const { t } = useTranslation();
  const { status, reload } = useStatus();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  useClosed();
  const j = status.update?.just_updated;
  const isPatch = j?.kind === 'hotpatch';
  const targetVer = j?.to || status.version;
  const key = `seen:${isPatch ? `patch:${targetVer}` : targetVer}`;
  if (!j || closedSet().has(key)) return null;
  const seen = async () => {
    setOpen(false);
    markClosed(key);
    await api.post('/update/seen').catch((e) => toast(errorText(t, e), 'error'));
    reload();
  };
  const msg = isPatch
    ? t(j.auto ? 'update.just_updated_patch_auto' : 'update.just_updated_patch', { version: targetVer })
    : t(j.auto ? 'update.just_updated_auto' : 'update.just_updated', { from: j.from, version: status.version });
  return (
    <div className="banner banner-ok" role="status">
      {isPatch ? <Zap size={18} aria-hidden="true" style={{ flex: 'none', marginTop: 2 }} /> : <CheckCircle2 size={18} aria-hidden="true" style={{ flex: 'none', marginTop: 2 }} />}
      <span className="grow">
        <DeviceLabel />
        {msg}
      </span>
      {j.notes && (
        <span className="banner-actions">
          <Button variant="ghost" onClick={() => setOpen(true)}>
            {t('update.whats_new')}
          </Button>
        </span>
      )}
      <button type="button" className="btn btn-plain btn-icon banner-x" onClick={seen} aria-label={t('action.close')} title={t('action.close')}>
        <X size={18} />
      </button>
      <Modal open={open} onClose={() => setOpen(false)} title={t('update.whats_new_title', { version: targetVer })}>
        <ReleaseNotes notes={j.notes} />
        <div className="modal-actions">
          <Button onClick={seen}>{t('update.got_it')}</Button>
        </div>
      </Modal>
    </div>
  );
}

/** 更新策略（自动更新 / 仅后台下载 / 手动更新）与使用统计。 */
function UpdatePolicy() {
  const { t } = useTranslation();
  const { status, reload } = useStatus();
  const toast = useToast();
  const { busy, error, run } = useAction();
  const u = status.update ?? {};
  const mode = u.mode || (status.settings.auto_update !== false ? 'auto' : 'manual');
  const reason = u.cannot_reason;
  const set = async (patch) => {
    const r = await run(() => api.put('/settings', patch));
    if (r) {
      toast(t('common.saved'));
      reload();
    }
  };
  const modeOptions = [
    ['auto', t('update.mode_auto')],
    ['download', t('update.mode_download')],
    ['manual', t('update.mode_manual')],
  ];
  const modeDesc = t(`update.mode_${mode}_desc`);

  // 空闲自动更新状态提示（仅大版本需要等空闲；小补丁零重启立即热应用）
  let idleHint = null;
  if (mode === 'auto' && u.available && u.can_install && u.idle) {
    if (u.idle.open_terminals > 0) {
      idleHint = t('update.idle_open_terminals', { count: u.idle.open_terminals });
    } else if (u.idle.idle_remaining_seconds != null && u.idle.idle_remaining_seconds > 0) {
      idleHint = t('update.idle_countdown', { min: Math.max(1, Math.ceil(u.idle.idle_remaining_seconds / 60)) });
    }
  }

  return (
    <>
      <Row label={t('update.mode_label')} hint={modeDesc} stack>
        <Seg
          value={mode}
          options={modeOptions}
          label={t('update.mode_label')}
          onChange={(update_mode) => !busy && set({ update_mode, auto_update: update_mode === 'auto' })}
        />
      </Row>
      {idleHint && <Note kind="info">{idleHint}</Note>}
      {mode !== 'manual' && ['dev', 'unsupported', 'readonly'].includes(reason) && <Note kind="warn">{t(`update.manual.${reason}`)}</Note>}
      <Row id="set-telemetry" label={t('update.telemetry')} hint={t('update.telemetry_hint')}>
        <Switch checked={status.settings.telemetry !== false} disabled={busy} onChange={(telemetry) => set({ telemetry })} label={t('update.telemetry')} />
      </Row>
      <ErrorNote error={error} />
    </>
  );
}

/** 更新历史时间线（可折叠，区分热补丁与大版本）。 */
function UpdateHistory({ history }) {
  const { t, i18n } = useTranslation();
  if (!Array.isArray(history) || !history.length) return null;
  const isEn = i18n.language?.startsWith('en');
  const labelFor = (action) => {
    if (action === 'hotpatch') return t('update.history_hotpatch');
    if (action === 'patch_rollback') return t('update.history_patch_rollback');
    if (action === 'rollback') return t('update.history_rollback');
    return t('update.history_upgrade');
  };
  return (
    <div className="update-history-wrap">
      <More
        summary={
          <span className="update-history-summary">
            <History size={14} aria-hidden="true" />
            {t('update.history_title', { count: history.length })}
          </span>
        }
      >
        <ul className="update-history-list">
          {history.map((rec, idx) => (
            <li key={`${rec.at}-${idx}`}>
              <span className={`badge ${rec.ok ? 'badge-ok' : 'badge-warn'}`}>{labelFor(rec.action)}</span>
              <span className="mono update-history-ver">
                {rec.from} → {rec.to || '?'}
              </span>
              <span className="small muted">{t(rec.auto ? 'update.history_auto' : 'update.history_manual')}</span>
              {rec.duration_ms > 0 && <span className="small muted">{fmtDuration(rec.duration_ms, isEn)}</span>}
              <span className="small muted update-history-time">{formatTime(rec.at)}</span>
              {!rec.ok && rec.error && <span className="small update-history-err">{rec.error}</span>}
            </li>
          ))}
        </ul>
      </More>
    </div>
  );
}

/** 设置页里的版本健康状态、小补丁热更新管理、更新策略、一键更新、安全回退与更新历史。 */
export function UpdateCheck() {
  if (consoleHost.Version) return <consoleHost.Version />;
  return <ClassicUpdateCheck />;
}

function ClassicUpdateCheck() {
  const { t } = useTranslation();
  const { status, reload } = useStatus();
  const openUpdate = useUpdateDialog();
  const confirm = useConfirm();
  const { busy, error, run } = useAction();
  const u = status.update ?? {};
  const patch = u.patch ?? {};
  const patchAvail = Boolean(patch.available && patch.latest?.id);
  const patchReload = needsPatchReload(getLoadedPatchId(), patch.active);
  const staged = Boolean(u.staged?.version && u.staged.version === u.version && u.can_install);
  const rollbackVer = u.rollback?.version;

  const doRollback = async () => {
    if (!rollbackVer) return;
    const ok = await confirm({
      title: t('update.rollback_confirm_title', { version: rollbackVer }),
      body: t('update.rollback_confirm_body', { version: rollbackVer }),
      confirm: t('update.rollback_action', { version: rollbackVer }),
    });
    if (!ok) return;
    const r = await run(() => api.post('/update/rollback', { version: rollbackVer }));
    if (r) reload();
  };

  const doPatchRollback = async (target) => {
    const isBuiltin = target === 'builtin';
    const targetName = isBuiltin ? t('update.patch_rollback_builtin_name') : target;
    const ok = await confirm({
      title: t('update.patch_rollback_confirm_title'),
      body: t('update.patch_rollback_confirm_body', { target: targetName }),
      confirm: isBuiltin ? t('update.patch_rollback_builtin') : t('update.patch_rollback_prev', { id: target }),
    });
    if (!ok) return;
    const r = await run(() => api.post('/update/patch/rollback', { target }));
    if (r) window.location.reload();
  };

  const hasUpdate = u.available || patchAvail || patchReload;

  return (
    <>
      <UpdatePolicy />
      <Row
        label={
          <span className="update-row-title">
            {patchReload ? (
              <span className="update-dot-text">{t('update.patch_reload_now')}</span>
            ) : patchAvail && !u.available ? (
              <span className="update-dot-text">{t('update.patch_badge', { tag: patch.latest.id })}</span>
            ) : u.available ? (
              <span className="update-dot-text">{t('gate.update', { version: u.version })}</span>
            ) : (
              t('settings.check_update')
            )}
            {patchAvail && (
              <span className="badge badge-ok">
                <Zap size={11} aria-hidden="true" /> {t('update.patch_zero_restart_badge')}
              </span>
            )}
            {staged && (
              <span className="badge badge-ok">
                <Zap size={11} aria-hidden="true" /> {t('update.staged_badge')}
              </span>
            )}
            {!hasUpdate && u.health?.verified && (
              <span className="badge badge-ok">
                <ShieldCheck size={11} aria-hidden="true" /> {t('update.health_verified')}
              </span>
            )}
            {!hasUpdate && u.health?.observing && (
              <span className="badge">
                <Clock size={11} aria-hidden="true" /> {t('update.health_observing')}
              </span>
            )}
          </span>
        }
        hint={
          staged
            ? t('update.staged_ready', { version: u.version })
            : patchAvail
              ? t('update.patch_keeps_tasks')
              : u.available
                ? undefined
                : u.checked_at
                  ? t('update.checked_at', { when: formatTime(u.checked_at) })
                  : t('update.auto_check')
        }
      >
        {patchReload ? (
          <Button variant="primary" icon={RefreshCw} onClick={() => window.location.reload()}>
            {t('update.patch_reload_now')}
          </Button>
        ) : (
          <Button
            variant={hasUpdate ? 'primary' : 'ghost'}
            icon={patchAvail && !u.available ? Zap : staged ? Zap : u.available ? Download : RefreshCw}
            onClick={openUpdate}
          >
            {t(
              patchAvail && !u.available
                ? 'update.patch_apply_now'
                : staged
                  ? 'update.restart_to_update'
                  : u.available
                    ? 'update.view'
                    : 'settings.check_update',
            )}
          </Button>
        )}
      </Row>
      {patch.active && (
        <Row
          label={
            <span className="update-row-title">
              {t('update.patch_active_title')}
              <span className="badge badge-ok">
                <Zap size={11} aria-hidden="true" /> <span className="mono">{patch.active}</span>
              </span>
              {patch.verified && (
                <span className="badge badge-ok">
                  <ShieldCheck size={11} aria-hidden="true" /> {t('update.health_verified')}
                </span>
              )}
            </span>
          }
          hint={t('update.patch_active_hint', { core: u.current })}
        >
          <span className="inline">
            {patch.previous && patch.previous !== patch.active && (
              <Button variant="ghost" icon={RotateCcw} busy={busy} onClick={() => doPatchRollback(patch.previous)}>
                {t('update.patch_rollback_prev', { id: shortPatchTag(patch.previous, u.current) })}
              </Button>
            )}
            <Button variant="ghost" icon={RotateCcw} busy={busy} onClick={() => doPatchRollback('builtin')}>
              {t('update.patch_rollback_builtin')}
            </Button>
          </span>
        </Row>
      )}
      {rollbackVer && (
        <Row label={t('update.rollback_title')} hint={t('update.rollback_hint', { version: rollbackVer })}>
          <Button variant="ghost" icon={RotateCcw} busy={busy} onClick={doRollback}>
            {t('update.rollback_action', { version: rollbackVer })}
          </Button>
        </Row>
      )}
      <ErrorNote error={error} />
      <UpdateHistory history={u.history} />
    </>
  );
}
