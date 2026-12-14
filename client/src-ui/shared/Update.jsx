// 检查更新、后台预下载、断点续传、一键更新与安全回退。
// - 两阶段更新：后台静默预下载并校验 SHA-256（支持 HTTP Range 断点续传、自动退避重试与取消），就绪后一键重启秒级应用。
// - 三种更新策略：自动更新（后台下载 + 空闲自动重启）、仅后台下载（静默下载，手动重启）、手动更新。
// - 实时四阶段进度管线（下载 → 校验 → 安装 → 重启），含下载速度与预计剩余时间。
// - 支持 Linux 多版本健康状态展示、一键安全回退到上一稳定版本，以及本地更新历史记录。
import { ArrowRight, Check, CheckCircle2, Clock, Download, History, RefreshCw, RotateCcw, ShieldCheck, Sparkles, X, Zap } from 'lucide-react';
import { createContext, useContext, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useStatus, webUrl } from '../App.jsx';
import { api } from './api.js';
import { deviceName, useDevices } from './devices.jsx';
import { errorText } from './i18n.js';
import { formatTime } from './time.js';
import { Button, ErrorNote, Modal, More, Note, Row, Seg, Switch, useAction, useConfirm, useToast } from './ui.jsx';
import { fmtBytes, fmtDuration, fmtEta, fmtSpeed, isActiveJob, parseInline, parseReleaseNotes, stageIndex } from './updateHelpers.js';

/** 重启超过这么久还没换成新版本：提示刷新页面看看（可能新版本没能自己启动） */
const SLOW_RESTART_MS = 60_000;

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

/** 要不要提醒（角标、横幅）：有新版本且没被关掉；必须更新的版本关不掉。 */
export function shouldRemind(u) {
  return Boolean(u?.available && (u.required || (!u.dismissed && !closedSet().has(`dismiss:${u.version}`))));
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

export function UpdateProvider({ children }) {
  const [open, setOpen] = useState(false);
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

/** 四阶段可视化管线：下载 → 校验 → 安装 → 重启 */
function StageStepper({ state }) {
  const { t } = useTranslation();
  const idx = stageIndex(state);
  if (idx < 0) return null;
  const steps = [
    t('update.stage_download'),
    t('update.stage_verify'),
    t('update.stage_install'),
    t('update.stage_restart'),
  ];
  return (
    <ol className="update-stepper" aria-hidden="true">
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
      <StageStepper state={job.state} />
      <div className="update-bar" data-indeterminate={pct == null || undefined}>
        <span style={pct == null ? undefined : { width: `${pct}%` }} />
      </div>
      <p className="small muted update-progress-text">{label}</p>
    </div>
  );
}

/**
 * 更新进行中：每秒刷新进度；重启期间连不上是正常的，版本变了就刷新页面。
 * 放在 Provider 里而不是弹窗里：弹窗关掉（在后台更新）后进度照样走，换了版本照样自动刷新。
 */
function useUpdateProgress() {
  const { status, reload } = useStatus();
  const active = isActiveJob(status.update?.job?.state);
  useEffect(() => {
    if (!active) return undefined;
    const from = status.version;
    const id = setInterval(async () => {
      try {
        const s = await api.get('/status');
        if (s.version !== from) window.location.reload();
        else reload();
      } catch {
        /* 正在重启 */
      }
    }, 1000);
    return () => clearInterval(id);
  }, [active]);
}

function UpdateDialog({ open, onClose }) {
  const { t, i18n } = useTranslation();
  const { status, reload } = useStatus();
  const { busy, error, setError, run } = useAction();
  const u = status.update ?? {};
  const job = u.job ?? { state: 'idle' };
  const active = isActiveJob(job.state);
  const staged = Boolean(u.staged?.version && u.staged.version === u.version);
  const pkgSize = fmtBytes(u.staged?.size_bytes || u.package_size);
  const { elapsed, slow } = useRestartTimer(job);

  // 打开时查一次，拿到当前语言的更新说明
  useEffect(() => {
    if (!open) return;
    setError(null);
    run(() => api.get(`/update?locale=${i18n.language}`)).then((r) => r && reload());
  }, [open]);

  const install = () => run(() => api.post('/update/install')).then((r) => r && reload());
  const prefetch = () => run(() => api.post('/update/download')).then((r) => r && reload());
  const cancel = () => run(() => api.post('/update/cancel')).then((r) => r && reload());
  const later = async () => {
    if (u.available && !u.required && u.version) await dismissVersion(u.version);
    reload();
    onClose();
  };

  return (
    <Modal open={open} onClose={onClose} title={t('update.title')}>
      {!u.available ? (
        <>
          <Note kind={u.check_error ? 'warn' : 'ok'}>
            {u.check_error ? t('update.check_failed') : t('update.latest', { version: u.current })}
          </Note>
          {u.checked_at && <p className="small muted">{t('update.checked_at', { when: formatTime(u.checked_at) })}</p>}
        </>
      ) : (
        <>
          <div className="update-versions">
            <span className="mono">{u.current}</span>
            <ArrowRight size={16} aria-hidden="true" />
            <b className="mono">{u.version}</b>
            {staged && (
              <span className="badge badge-ok">
                <Zap size={12} aria-hidden="true" /> {t('update.staged_badge')}
              </span>
            )}
            {u.required && <span className="badge badge-warn">{t('update.required_badge')}</span>}
          </div>
          <div className="update-meta small muted">
            {u.published_at && <span>{t('update.published', { when: formatTime(u.published_at) })}</span>}
            {pkgSize && <span>{t('update.size_label', { size: pkgSize })}</span>}
          </div>
          <ReleaseNotes notes={u.notes} />
          {job.state === 'failed' && (
            <Note kind="error">
              {errorText(t, { code: job.code, params: { detail: job.detail } })}
            </Note>
          )}
          {active ? (
            <>
              <Progress job={job} restartElapsed={elapsed} />
              <p className="small muted">
                {job.state === 'downloading' ? t('update.cancel_hint') : t('update.background_hint')}
              </p>
              {slow && <Note kind="warn">{t('update.slow_restart')}</Note>}
            </>
          ) : !u.can_install ? (
            <Note>{t(`update.manual.${u.cannot_reason ?? 'unsupported'}`)}</Note>
          ) : staged ? (
            <Note kind="ok">{t('update.keeps_tasks_staged')}</Note>
          ) : (
            <>
              <p className="small muted">{t('update.keeps_tasks')}</p>
              {u.auto && <p className="small muted">{t('update.auto_pending')}</p>}
            </>
          )}
        </>
      )}
      <ErrorNote error={error} />
      <div className="modal-actions">
        {!u.available ? (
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
              {t(u.required ? 'action.close' : 'update.later')}
            </Button>
            {u.can_install ? (
              <>
                {!staged && (
                  <Button variant="secondary" busy={busy} onClick={prefetch}>
                    {t('update.download_background')}
                  </Button>
                )}
                <Button icon={staged ? Zap : Download} busy={busy} onClick={install}>
                  {t(staged ? 'update.restart_to_update' : job.state === 'failed' ? 'update.retry' : 'update.install')}
                </Button>
              </>
            ) : (
              <a className="btn btn-primary" href={webUrl(status, '/download')} target="_blank" rel="noopener noreferrer">
                <Download size={18} aria-hidden="true" />
                {t('gate.download')}
              </a>
            )}
          </>
        )}
      </div>
    </Modal>
  );
}

/** 顶部横幅：更新进度 / 预下载就绪一键重启 / 发现新版本提醒。 */
export function UpdateBanner() {
  const { t, i18n } = useTranslation();
  const { status, reload } = useStatus();
  const toast = useToast();
  const { busy, run } = useAction();
  useClosed();
  const openUpdate = useUpdateDialog();
  const u = status.update;
  const job = u?.job ?? { state: 'idle' };
  const { elapsed, slow } = useRestartTimer(job);

  if (isActiveJob(job.state)) {
    const isBg = job.state === 'downloading' && job.background;
    const prefix = isBg
      ? t('update.banner_bg_downloading', { version: job.version || u.version || '' })
      : t('update.banner_progress', { version: job.version || u.version || '' });
    return (
      <div className="banner banner-info" role="status" aria-live="polite">
        <RefreshCw size={18} aria-hidden="true" className="spin" style={{ flex: 'none' }} />
        <span className="grow">
          <DeviceLabel />
          {prefix} · {progressText(t, i18n, job, elapsed)}
          {slow && <span style={{ display: 'block' }}>{t('update.slow_restart')}</span>}
        </span>
        {slow ? (
          <Button variant="ghost" onClick={() => window.location.reload()}>
            {t('update.reload_page')}
          </Button>
        ) : (
          <Button variant="ghost" onClick={openUpdate}>
            {t('update.view')}
          </Button>
        )}
      </div>
    );
  }
  if (!shouldRemind(u)) return null;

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
      {!u.required && (
        <button type="button" className="btn btn-plain btn-icon banner-x" onClick={dismiss} aria-label={t('update.dismiss')} title={t('update.dismiss')}>
          <X size={18} />
        </button>
      )}
    </div>
  );
}

/** 更新完成后的提示：“已更新到 x.y.z”，可查看这次的更新说明；× 关掉后不再出现。 */
export function JustUpdatedBanner() {
  const { t } = useTranslation();
  const { status, reload } = useStatus();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  useClosed();
  const j = status.update?.just_updated;
  const key = `seen:${status.version}`;
  if (!j || closedSet().has(key)) return null;
  const seen = async () => {
    setOpen(false);
    markClosed(key);
    await api.post('/update/seen').catch((e) => toast(errorText(t, e), 'error'));
    reload();
  };
  return (
    <div className="banner banner-ok" role="status">
      <CheckCircle2 size={18} aria-hidden="true" style={{ flex: 'none', marginTop: 2 }} />
      <span className="grow">
        <DeviceLabel />
        {t(j.auto ? 'update.just_updated_auto' : 'update.just_updated', { from: j.from, version: status.version })}
      </span>
      {j.notes && (
        <Button variant="ghost" onClick={() => setOpen(true)}>
          {t('update.whats_new')}
        </Button>
      )}
      <button type="button" className="btn btn-plain btn-icon banner-x" onClick={seen} aria-label={t('action.close')} title={t('action.close')}>
        <X size={18} />
      </button>
      <Modal open={open} onClose={() => setOpen(false)} title={t('update.whats_new_title', { version: status.version })}>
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
    { value: 'auto', label: t('update.mode_auto') },
    { value: 'download', label: t('update.mode_download') },
    { value: 'manual', label: t('update.mode_manual') },
  ];
  const modeDesc = t(`update.mode_${mode}_desc`);

  // 空闲自动更新状态提示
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

/** 更新历史时间线（可折叠）。 */
function UpdateHistory({ history }) {
  const { t, i18n } = useTranslation();
  if (!Array.isArray(history) || !history.length) return null;
  const isEn = i18n.language?.startsWith('en');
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
              <span className={`badge ${rec.ok ? 'badge-ok' : 'badge-warn'}`}>
                {t(rec.action === 'rollback' ? 'update.history_rollback' : 'update.history_upgrade')}
              </span>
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

/** 设置页里的版本健康状态、更新策略、一键更新、安全回退与更新历史。 */
export function UpdateCheck() {
  const { t } = useTranslation();
  const { status, reload } = useStatus();
  const openUpdate = useUpdateDialog();
  const confirm = useConfirm();
  const toast = useToast();
  const { busy, run } = useAction();
  const u = status.update ?? {};
  const staged = Boolean(u.staged?.version && u.staged.version === u.version && u.can_install);
  const rollbackVer = u.rollback?.version;

  const doRollback = async () => {
    if (!rollbackVer) return;
    const ok = await confirm({
      title: t('update.rollback_confirm_title', { version: rollbackVer }),
      body: t('update.rollback_confirm_body', { version: rollbackVer }),
      confirmText: t('update.rollback_action', { version: rollbackVer }),
    });
    if (!ok) return;
    const r = await run(() => api.post('/update/rollback', { version: rollbackVer })).catch((e) => {
      toast(errorText(t, e), 'error');
      return null;
    });
    if (r) reload();
  };

  return (
    <>
      <UpdatePolicy />
      <Row
        label={
          <span className="update-row-title">
            {u.available ? <span className="update-dot-text">{t('gate.update', { version: u.version })}</span> : t('settings.check_update')}
            {staged && (
              <span className="badge badge-ok">
                <Zap size={11} aria-hidden="true" /> {t('update.staged_badge')}
              </span>
            )}
            {!u.available && u.health?.verified && (
              <span className="badge badge-ok">
                <ShieldCheck size={11} aria-hidden="true" /> {t('update.health_verified')}
              </span>
            )}
            {!u.available && u.health?.observing && (
              <span className="badge">
                <Clock size={11} aria-hidden="true" /> {t('update.health_observing')}
              </span>
            )}
          </span>
        }
        hint={
          staged
            ? t('update.staged_ready', { version: u.version })
            : u.available
              ? undefined
              : u.checked_at
                ? t('update.checked_at', { when: formatTime(u.checked_at) })
                : t('update.auto_check')
        }
      >
        <Button variant={u.available ? 'primary' : 'ghost'} icon={staged ? Zap : u.available ? Download : RefreshCw} onClick={openUpdate}>
          {t(staged ? 'update.restart_to_update' : u.available ? 'update.view' : 'settings.check_update')}
        </Button>
      </Row>
      {rollbackVer && (
        <Row label={t('update.rollback_title')} hint={t('update.rollback_hint', { version: rollbackVer })}>
          <Button variant="ghost" icon={RotateCcw} busy={busy} onClick={doRollback}>
            {t('update.rollback_action', { version: rollbackVer })}
          </Button>
        </Row>
      )}
      <UpdateHistory history={u.history} />
    </>
  );
}
