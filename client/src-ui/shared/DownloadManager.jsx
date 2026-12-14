// 桌面应用内置下载管理器：实时进度条、下载速度、取消/重试、打开文件、在文件管理器中定位、历史清理。
// 后端见 src/downloads.rs（/api/desktop/downloads*）。仅在 Win/Mac 桌面应用主窗口中显示。
import { CheckCircle2, Download, ExternalLink, FolderOpen, RotateCw, Trash2, X, XCircle } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { deviceTransport, localApi, selectedDevice, terminalDevice } from './api.js';
import { errorText } from './i18n.js';
import { isDesktopApp } from './layers.js';
import { formatBytes } from './xfer.js';
import { useToast } from './ui.jsx';

const EVENT = 'll-downloads-changed';

/**
 * 在桌面应用中通过内置下载管理器发起下载（带实时进度、速度、取消与历史）。
 * 返回 Promise<DownloadItem>。
 */
export async function startAppDownload(url, { filename, device, ep } = {}) {
  const dev = device ?? (ep?.id ? terminalDevice(ep.id) : selectedDevice());
  const { outer, shared } = deviceTransport(dev);
  const item = await localApi.post('/desktop/downloads', {
    url,
    filename: filename || undefined,
    device: outer || undefined,
    shared: shared || undefined,
  });
  window.dispatchEvent(new CustomEvent(EVENT, { detail: { open: true } }));
  return item;
}

/** 侧栏底部 / 窄栏的下载管理入口按钮 + 悬浮面板（仅桌面应用主窗口显示） */
export function DownloadManagerButton({ rail = false }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState([]);
  const panelRef = useRef(null);
  const btnRef = useRef(null);

  const active = items.filter((x) => x.state === 'downloading');
  const activeCount = active.length;

  useEffect(() => {
    if (!isDesktopApp) return undefined;
    let dead = false;
    const load = () =>
      localApi.get('/desktop/downloads').then(
        (r) => !dead && setItems(r?.items ?? []),
        () => {},
      );
    load();
    const onChanged = (e) => {
      load();
      if (e?.detail?.open) setOpen(true);
    };
    window.addEventListener(EVENT, onChanged);
    return () => {
      dead = true;
      window.removeEventListener(EVENT, onChanged);
    };
  }, []);

  // 有活跃下载或面板打开时轮询进度（600ms）；空闲且收起时不轮询
  useEffect(() => {
    if (!isDesktopApp || (!open && activeCount === 0)) return undefined;
    let dead = false;
    const tick = () =>
      localApi.get('/desktop/downloads').then(
        (r) => !dead && setItems(r?.items ?? []),
        () => {},
      );
    tick();
    const iv = setInterval(tick, activeCount > 0 ? 600 : 2500);
    return () => {
      dead = true;
      clearInterval(iv);
    };
  }, [open, activeCount]);

  // 点面板外面关闭
  useEffect(() => {
    if (!open) return undefined;
    const onDown = (e) => {
      if (panelRef.current?.contains(e.target) || btnRef.current?.contains(e.target)) return;
      setOpen(false);
    };
    const onKey = (e) => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [open]);

  if (!isDesktopApp) return null;

  const act = async (fn) => {
    try {
      await fn();
      const r = await localApi.get('/desktop/downloads');
      setItems(r?.items ?? []);
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };

  const hasFinished = items.some((x) => x.state !== 'downloading');

  return (
    <div className={rail ? 'dl-wrap dl-wrap-rail' : 'dl-wrap'}>
      <button
        ref={btnRef}
        type="button"
        className={rail ? `rail-btn ${open ? 'active' : ''}` : `btn btn-plain spane-gear dl-trigger ${open ? 'active' : ''}`}
        onClick={() => setOpen((v) => !v)}
        aria-label={t('dl.title')}
        aria-expanded={open}
        title={activeCount > 0 ? t('dl.active_title', { count: activeCount }) : t('dl.title')}
      >
        {rail ? (
          <>
            <span className="rail-ico">
              <Download size={20} aria-hidden="true" />
              {activeCount > 0 && <span className="dl-badge">{activeCount}</span>}
            </span>
            <span className="rail-label">{t('dl.short')}</span>
          </>
        ) : (
          <>
            <Download size={17} aria-hidden="true" />
            {activeCount > 0 && <span className="dl-badge">{activeCount}</span>}
          </>
        )}
      </button>
      {open && (
        <div ref={panelRef} className="dl-panel" role="dialog" aria-label={t('dl.title')}>
          <div className="dl-head">
            <strong>{t('dl.title')}</strong>
            <div className="dl-head-acts">
              {hasFinished && (
                <button type="button" className="btn btn-plain btn-xs" onClick={() => act(() => localApi.post('/desktop/downloads/clear'))} title={t('dl.clear')}>
                  <Trash2 size={13} aria-hidden="true" /> {t('dl.clear')}
                </button>
              )}
              <button type="button" className="btn btn-plain btn-icon btn-xs" onClick={() => setOpen(false)} aria-label={t('action.close')}>
                <X size={15} />
              </button>
            </div>
          </div>
          {items.length === 0 ? (
            <p className="dl-empty small muted">{t('dl.empty')}</p>
          ) : (
            <ul className="dl-list">
              {items.map((item) => {
                const pct = item.total > 0 ? Math.min(100, Math.round((item.received / item.total) * 100)) : null;
                return (
                  <li key={item.id} className={`dl-item dl-${item.state}`}>
                    <div className="dl-item-top">
                      <span className="dl-name ellipsis" title={item.path || item.filename}>
                        {item.filename}
                      </span>
                      <div className="dl-item-acts">
                        {item.state === 'downloading' && (
                          <button type="button" className="btn btn-plain btn-icon btn-xs" onClick={() => act(() => localApi.post(`/desktop/downloads/${item.id}/cancel`))} aria-label={t('dl.cancel')} title={t('dl.cancel')}>
                            <XCircle size={14} />
                          </button>
                        )}
                        {item.state === 'done' && (
                          <>
                            <button type="button" className="btn btn-plain btn-icon btn-xs" onClick={() => act(() => localApi.post(`/desktop/downloads/${item.id}/open`))} aria-label={t('dl.open')} title={t('dl.open')}>
                              <ExternalLink size={14} />
                            </button>
                            <button type="button" className="btn btn-plain btn-icon btn-xs" onClick={() => act(() => localApi.post(`/desktop/downloads/${item.id}/reveal`))} aria-label={t('dl.reveal')} title={t('dl.reveal')}>
                              <FolderOpen size={14} />
                            </button>
                          </>
                        )}
                        {(item.state === 'failed' || item.state === 'cancelled') && (
                          <button type="button" className="btn btn-plain btn-icon btn-xs" onClick={() => act(() => localApi.post(`/desktop/downloads/${item.id}/retry`))} aria-label={t('dl.retry')} title={t('dl.retry')}>
                            <RotateCw size={14} />
                          </button>
                        )}
                        {item.state !== 'downloading' && (
                          <button type="button" className="btn btn-plain btn-icon btn-xs" onClick={() => act(() => localApi.delete(`/desktop/downloads/${item.id}`))} aria-label={t('dl.remove')} title={t('dl.remove')}>
                            <X size={14} />
                          </button>
                        )}
                      </div>
                    </div>
                    {item.state === 'downloading' ? (
                      <>
                        <div className="dl-bar">
                          <div className={`dl-bar-fill ${pct == null ? 'indeterminate' : ''}`} style={pct != null ? { width: `${pct}%` } : undefined} />
                        </div>
                        <div className="dl-meta small muted mono">
                          <span>
                            {!item.total && !item.received && item.url?.includes('/api/fs/zip?') ? t('fb.zip_wait') : formatBytes(item.received)}
                            {item.total ? ` / ${formatBytes(item.total)} (${pct}%)` : ''}
                          </span>
                          {item.speed > 0 && <span>{formatBytes(item.speed)}/s</span>}
                        </div>
                      </>
                    ) : (
                      <div className="dl-meta small muted">
                        {item.state === 'done' ? (
                          <span className="dl-ok">
                            <CheckCircle2 size={12} aria-hidden="true" /> {t('dl.done')}
                            {item.received > 0 ? ` · ${formatBytes(item.received)}` : ''}
                          </span>
                        ) : item.state === 'cancelled' ? (
                          <span>{t('dl.cancelled')}</span>
                        ) : (
                          <span className="dl-err" title={item.error || ''}>
                            {t('dl.failed')}{item.error ? `: ${item.error}` : ''}
                          </span>
                        )}
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
