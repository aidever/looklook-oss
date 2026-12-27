import { consoleHref } from './consoleHost.js';
// 全会话统一链接悬浮菜单（对话 UI + 终端 iframe）：
// - 零配置：点击链接即弹出精美悬浮动作面板（桌面端智能定位，移动端底部抽屉）；
// - 未设置/多目标未选/失效默认：本机打开 / 复制链接 / 前往远程浏览器页面配置或重选默认项（不静默切换）；
// - 已设置默认 Facet 浏览器：@serverID 走受管工作区 /browser/profiles/{id}/workspace {op:'create',url}，
//   自定义 Profile 沿用独立模式 /browser/profiles/{id}/open-url；
// - ⌘ / Ctrl + 点击同样弹菜单（不再直开），右键交给全局菜单，触屏长按保留系统操作。
import Select from './Select.jsx';
import { Copy, ExternalLink, Globe, Link2, RefreshCw, Settings2, ShieldAlert, X } from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';

import { useStatus } from '../App.jsx';
import { api, deviceApi } from './api.js';
import { copyText, showManualCopy } from './chatCopy.js';
import { CLAUDE_DOMAINS, matchClaudeDomain } from './claudeDomains.js';
import { errorText } from './i18n.js';
import { isDesktopApp, useLayer } from './layers.js';
import { Row } from './page.jsx';
import { SyncLabel } from './SettingsSync.jsx';
import { termFocus } from './termFrame.js';
import { Button, Card, ErrorNote, Switch, useAction, useConfirm, useToast } from './ui.jsx';

const stateCache = new Map();
const STATE_TTL = 15_000;

export function invalidateBrowserState(device) {
  for (const key of stateCache.keys()) {
    if (device == null || key === String(device ?? '')) stateCache.delete(key);
  }
}

export function cachedBrowserState(device) {
  return stateCache.get(String(device ?? ''))?.data ?? null;
}

export function fetchBrowserState(device, force = false) {
  const key = String(device ?? '');
  const hit = stateCache.get(key);
  if (!force && hit && Date.now() - hit.at < STATE_TTL) return hit.job;
  const client = device != null ? deviceApi(device) : api;
  const job = client.get('/browser/state').then(
    (d) => {
      const val = d && typeof d === 'object' ? d : { mode: 'none', profiles: [], servers: [] };
      stateCache.set(key, { at: Date.now(), job: Promise.resolve(val), data: val });
      return val;
    },
    () => {
      stateCache.delete(key);
      return null;
    },
  );
  stateCache.set(key, { at: Date.now(), job, data: hit?.data ?? null });
  return job;
}

export function browserTargets(state) {
  const servers = Array.isArray(state?.servers) ? state.servers : [];
  const profiles = Array.isArray(state?.profiles) ? state.profiles : [];
  return [
    ...servers.map((s) => ({
      id: `@${s.id}`,
      kind: 'builtin',
      serverId: s.id,
      name: `${s.name || s.address || s.id} · 默认浏览器`,
      address: s.address || '',
      status: s.online === false ? 'offline' : 'running',
      online: s.online !== false,
    })),
    ...profiles.map((p) => ({
      id: p.id,
      kind: 'profile',
      serverId: p.server || '',
      name: p.name || p.id,
      status: p.status || 'stopped',
      os: p.os || '',
    })),
  ];
}

export function resolveDefaultTarget(state) {
  const targets = browserTargets(state);
  const defaultId = typeof state?.default_profile_id === 'string' ? state.default_profile_id : '';
  const target = defaultId ? targets.find((item) => item.id === defaultId) || null : null;
  const configuredId = typeof state?.configured_default_profile_id === 'string' ? state.configured_default_profile_id : '';
  const invalid = Boolean(state?.default_profile_invalid) || Boolean(defaultId && !target);
  return {
    targets,
    defaultId: target ? target.id : '',
    target,
    configuredId,
    invalid,
    ambiguous: !defaultId && !invalid && targets.length > 1,
    legacyPresent: Boolean(state?.legacy_binding_present),
    mode: state?.mode || 'none',
  };
}

function goBrowserPage(openWorkspace = false) {
  const next = consoleHref(openWorkspace ? '/browser?view=workspace' : '/browser');
  if (window.history.state?.llLayer) window.history.replaceState(null, '', next);
  else window.history.pushState(null, '', next);
  window.dispatchEvent(new PopStateEvent('popstate'));
}

const isWebUrl = (u) => /^https?:\/\//i.test(u);

function isMobileViewport() {
  return window.innerWidth <= 640 || window.matchMedia?.('(pointer: coarse)').matches;
}

function splitUrlPreview(url) {
  try {
    const u = new URL(url);
    const tail = `${u.pathname === '/' ? '' : u.pathname}${u.search}${u.hash}`;
    return { host: u.host, tail };
  } catch {
    return { host: url, tail: '' };
  }
}

export function useLinkOpen(device, onClosed) {
  const { t } = useTranslation();
  const { status } = useStatus();
  const toast = useToast();
  const confirm = useConfirm();
  const [menu, setMenu] = useState(null);
  const [busy, setBusy] = useState(false);
  const guardEnabled = status?.settings?.claude_link_guard !== false;

  useEffect(() => {
    fetchBrowserState(device, false);
  }, [device]);

  const closeMenu = useCallback(() => {
    setMenu(null);
    onClosed?.();
  }, [onClosed]);

  const openInFingerprint = useCallback(
    async (url, stateSnapshot) => {
      if (busy) return;
      const client = device != null ? deviceApi(device) : api;
      const snapshotInfo = resolveDefaultTarget(stateSnapshot);
      const notifyOpened = (res, openWorkspace = false) => {
        const msg = res?.started ? t('link_menu.started_opened_toast') : t('link_menu.opened_toast');
        toast(msg, 'ok', {
          label: t('link_menu.view_portal'),
          onClick: () => goBrowserPage(openWorkspace),
        });
      };
      setBusy(true);
      try {
        const fresh = await fetchBrowserState(device, true);
        if (!fresh) {
          toast('无法获取远程指纹浏览器状态，请稍后重试', 'error');
          return;
        }
        const info = resolveDefaultTarget(fresh);
        if (info.invalid) {
          toast('原默认指纹浏览器已失效，未自动切换其他身份，请前往远程浏览器页面重新选择', 'error');
          return;
        }
        if (!info.target) {
          toast(
            info.ambiguous
              ? '存在多个指纹浏览器身份且未设置默认，请先前往远程浏览器页面明确选择默认项'
              : '尚未配置远程指纹浏览器，请前往远程浏览器页面添加 Facet 服务器',
            'error',
          );
          return;
        }
        if (snapshotInfo.defaultId && info.defaultId !== snapshotInfo.defaultId) {
          toast('默认指纹浏览器已变更，请重新点击链接确认目标身份', 'error');
          return;
        }

        const target = info.target;
        const encodedId = encodeURIComponent(target.id);

        // 内置 @serverID Profile 统一走受管工作区创建，不访问托管服务也不静默回落
        if (target.id.startsWith('@')) {
          await client.post(`/browser/profiles/${encodedId}/workspace`, {
            op: 'create',
            url,
          });
          notifyOpened({ started: false }, true);
          return;
        }

        // 独立模式自定义 Profile 保持原有 open-url 行为
        const res = await client.post(`/browser/profiles/${encodedId}/open-url`, {
          url,
          auto_start: false,
        });
        if (res?.result === 'opened') {
          notifyOpened(res, Boolean(res.workspace));
          return;
        }
        if (res?.result === 'stopped') {
          const name = res.profile_name || target.name || target.id;
          const ok = await confirm({
            title: t('link_menu.start_confirm_title'),
            body: t(res.needs_restart ? 'link_menu.restart_confirm_body' : 'link_menu.start_confirm_body', { name }),
            confirm: t(res.needs_restart ? 'link_menu.restart_confirm_ok' : 'link_menu.start_confirm_ok'),
          });
          if (!ok) return;
          toast(t('link_menu.starting_toast'));
          const startedRes = await client.post(`/browser/profiles/${encodedId}/open-url`, {
            url,
            auto_start: true,
          });
          invalidateBrowserState(device);
          fetchBrowserState(device, true);
          notifyOpened(startedRes, Boolean(startedRes.workspace));
          return;
        }
      } catch (e) {
        if (e?.code === 'WORKSPACES_DISABLED') {
          toast('此服务器未启用工作空间，请以 --workspaces 启动 Facet 后重试', 'error');
        } else if (e?.code === 'PROFILE_NOT_FOUND') {
          invalidateBrowserState(device);
          toast('默认指纹浏览器配置已不存在，请前往远程浏览器页面重新选择', 'error');
        } else if (e?.code === 'ROLE_FORBIDDEN') {
          toast('当前会话无权操作该浏览器工作区', 'error');
        } else if (e?.code === 'BROWSER_NOT_BOUND') {
          invalidateBrowserState(device);
          toast('尚未配置远程指纹浏览器，请前往远程浏览器页面添加 Facet 服务器', 'error');
        } else {
          toast(errorText(t, e), 'error');
        }
      } finally {
        setBusy(false);
      }
    },
    [busy, device, confirm, toast, t],
  );

  const openMenuAt = useCallback(
    (url, x, y, opts = {}) => {
      if (!isWebUrl(url)) return false;
      try {
        if (new URL(url).origin === window.location.origin) return false;
      } catch {
        return false;
      }
      const initial = cachedBrowserState(device);
      setMenu({ url, x, y, top: opts.top ?? y - 8, browserState: initial });
      fetchBrowserState(device, true).then((fresh) => {
        if (!fresh) return;
        setMenu((cur) => (cur && cur.url === url ? { ...cur, browserState: fresh } : cur));
      });
      return true;
    },
    [device],
  );

  const onClickCapture = useCallback(
    (e) => {
      if (e.defaultPrevented || e.button !== 0) return;
      if (e.target.closest?.('.md img, .link-pop, .link-pop-backdrop')) return;
      const a = e.target.closest?.('a[href]');
      if (!a || a.hasAttribute('download') || a.classList.contains('md-file') || a.closest('[contenteditable="true"]')) return;
      const url = a.href;
      if (!isWebUrl(url)) return;
      try {
        if (new URL(url).origin === window.location.origin) return;
      } catch {
        return;
      }
      e.preventDefault();
      e.stopPropagation();
      const r = a.getBoundingClientRect();
      openMenuAt(url, r.left, r.bottom + 6, { top: r.top - 6 });
    },
    [openMenuAt],
  );

  const openLocalWithGuard = useCallback(
    async (url) => {
      const { host } = splitUrlPreview(url);
      const ok = await confirm({
        title: t('link_menu.claude_local_confirm_title'),
        body: <span className="link-guard-confirm">{t('link_menu.claude_local_confirm_body', { host })}</span>,
        confirm: t('link_menu.claude_local_confirm_ok'),
        danger: true,
      });
      if (!ok) return;
      window.open(url, '_blank', 'noopener,noreferrer');
    },
    [confirm, t],
  );

  const claudeDomain = menu && guardEnabled ? matchClaudeDomain(menu.url) : null;

  const node = (
    <>
      {menu && (
        <LinkActionPopover
          {...menu}
          claudeDomain={claudeDomain}
          busy={busy}
          onClose={closeMenu}
          onFingerprint={() => openInFingerprint(menu.url, menu.browserState)}
          onLocalOpen={claudeDomain ? () => openLocalWithGuard(menu.url) : null}
          onConfigure={() => goBrowserPage(false)}
          onCopy={async () => {
            if (await copyText(menu.url)) toast(t(claudeDomain ? 'link_menu.claude_copied' : 'link_menu.copied'));
            else showManualCopy(menu.url);
          }}
        />
      )}
    </>
  );

  return { onClickCapture, openMenuAt, menu: node };
}

/** 终端 iframe 内点击链接（term-inject.js 发 `looklook:open-link`）转交给统一悬浮菜单。 */
export function useTerminalLinkOpen(frame, device, enabled = true) {
  const refocus = useCallback(() => {
    if (enabled && !isMobileViewport()) termFocus(frame);
  }, [enabled, frame]);
  const links = useLinkOpen(device, refocus);
  const openRef = useRef(links.openMenuAt);
  openRef.current = links.openMenuAt;

  useEffect(() => {
    if (!enabled) return undefined;
    const onMsg = (e) => {
      if (e.data?.type !== 'looklook:open-link') return;
      if (!frame.current || e.source !== frame.current.contentWindow) return;
      if (e.origin !== window.location.origin) return;
      const url = String(e.data.url || '');
      if (!url) return;
      const rect = frame.current.getBoundingClientRect();
      const x = rect.left + (Number(e.data.x) || 24);
      const y = rect.top + (Number(e.data.y) || 24);
      openRef.current(url, x, y + 10, { top: y - 10, mod: Boolean(e.data.mod) });
    };
    window.addEventListener('message', onMsg);
    return () => window.removeEventListener('message', onMsg);
  }, [enabled, frame]);

  return links;
}

function LinkActionPopover({ url, x, y, top, browserState, claudeDomain, busy, onClose, onFingerprint, onLocalOpen, onConfigure, onCopy }) {
  const { t } = useTranslation();
  const ref = useRef(null);
  const sheet = isMobileViewport();
  useLayer(sheet, onClose);
  const [pos, setPos] = useState({ left: x, top: y, visibility: 'hidden' });
  const claudeWarn = Boolean(claudeDomain);

  useLayoutEffect(() => {
    if (sheet) return;
    const el = ref.current;
    if (!el) return;
    const w = el.offsetWidth;
    const h = el.offsetHeight;
    const below = y + h + 10 <= window.innerHeight;
    setPos({
      left: Math.max(10, Math.min(x, window.innerWidth - w - 10)),
      top: Math.max(10, below ? y : Math.max(10, top - h)),
      visibility: 'visible',
    });
  }, [sheet, x, y, top, browserState, claudeWarn]);

  useEffect(() => {
    const away = (e) => {
      if (!ref.current?.contains(e.target)) onClose();
    };
    const onKey = (e) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        onClose();
        return;
      }
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        const items = Array.from(ref.current?.querySelectorAll('[role="menuitem"]') || []);
        if (!items.length) return;
        e.preventDefault();
        const idx = items.indexOf(document.activeElement);
        const next = e.key === 'ArrowDown' ? (idx + 1) % items.length : (idx - 1 + items.length) % items.length;
        items[next]?.focus();
      }
    };
    document.addEventListener('pointerdown', away, true);
    document.addEventListener('keydown', onKey);
    window.addEventListener('resize', onClose);
    window.addEventListener('scroll', onClose, true);
    return () => {
      document.removeEventListener('pointerdown', away, true);
      document.removeEventListener('keydown', onKey);
      window.removeEventListener('resize', onClose);
      window.removeEventListener('scroll', onClose, true);
    };
  }, [onClose]);

  useEffect(() => {
    ref.current?.querySelector('[role="menuitem"]')?.focus({ preventScroll: true });
  }, []);

  const { host, tail } = splitUrlPreview(url);
  const info = resolveDefaultTarget(browserState);
  const target = info.target;
  const bound = Boolean(target);
  const status = target?.status;
  const statusText =
    target?.kind === 'builtin'
      ? target.online
        ? '工作区'
        : t('link_menu.status_offline')
      : status === 'running'
        ? t('link_menu.status_running')
        : status === 'starting'
          ? t('link_menu.status_starting')
          : status === 'offline'
            ? t('link_menu.status_offline')
            : t('link_menu.status_stopped');
  const statusTone =
    target?.kind === 'builtin'
      ? target.online
        ? 'ok'
        : 'bad'
      : status === 'running'
        ? 'ok'
        : status === 'starting'
          ? 'warn'
          : status === 'offline'
            ? 'bad'
            : 'idle';

  const pick = (fn) => () => {
    onClose();
    fn();
  };

  return createPortal(
    <>
      {sheet && <div className="link-pop-backdrop" onClick={onClose} aria-hidden="true" />}
      <div
        ref={ref}
        className={`link-pop ${sheet ? 'link-pop-sheet' : 'link-pop-fixed'}${claudeWarn ? ' is-claude-warn' : ''}`}
        role="menu"
        style={sheet ? undefined : pos}
        aria-label={url}
      >
        {sheet && <div className="link-pop-grab" aria-hidden="true" />}
        <div className="link-pop-head" title={url}>
          {claudeWarn && (
            <span className="link-pop-warn-ico" aria-hidden="true">
              <ShieldAlert size={15} />
            </span>
          )}
          <span className="link-pop-url">
            <strong className="link-pop-host">{host}</strong>
            {tail && <span className="link-pop-path">{tail}</span>}
          </span>
          {bound && (
            <button
              type="button"
              className="link-pop-gear"
              title="管理默认指纹浏览器"
              aria-label="管理默认指纹浏览器"
              onClick={pick(onConfigure)}
            >
              <Settings2 size={14} aria-hidden="true" />
            </button>
          )}
          {sheet && (
            <button type="button" className="link-pop-gear" aria-label={t('action.close')} onClick={onClose}>
              <X size={16} aria-hidden="true" />
            </button>
          )}
        </div>

        {claudeWarn && (
          <div className="link-pop-warn" role="alert">
            <div className="link-pop-warn-title">
              <ShieldAlert size={14} aria-hidden="true" />
              <span>{t('link_menu.claude_warn_title')}</span>
            </div>
            <p className="link-pop-warn-desc">
              {t(bound ? 'link_menu.claude_warn_desc_bound' : 'link_menu.claude_warn_desc_unbound', { domain: claudeDomain })}
            </p>
          </div>
        )}

        <div className="link-pop-body">
          {bound && (
            <button
              type="button"
              role="menuitem"
              className="link-pop-btn is-primary"
              disabled={busy}
              onClick={pick(onFingerprint)}
            >
              <span className="link-pop-ico">
                <Globe size={17} aria-hidden="true" />
              </span>
              <span className="link-pop-txt">
                <span className="link-pop-title">{t('link_menu.open_fingerprint')}</span>
                <span className="link-pop-sub">{target.name}</span>
              </span>
              <span className={`link-pop-pill is-${statusTone}`}>
                <span className="link-pop-dot" />
                {statusText}
              </span>
            </button>
          )}

          {claudeWarn ? (
            <button
              type="button"
              role="menuitem"
              className="link-pop-btn is-danger-action"
              onClick={pick(onLocalOpen)}
            >
              <span className="link-pop-ico">
                <ExternalLink size={17} aria-hidden="true" />
              </span>
              <span className="link-pop-txt">
                <span className="link-pop-title">{t(isDesktopApp ? 'link_menu.open_local_desktop' : 'link_menu.open_local')}</span>
                <span className="link-pop-sub is-warn-sub">{t('link_menu.claude_local_hint')}</span>
              </span>
            </button>
          ) : (
            <a
              role="menuitem"
              className={`link-pop-btn ${bound ? '' : 'is-primary'}`}
              href={url}
              target="_blank"
              rel="noopener noreferrer"
              onClick={onClose}
            >
              <span className="link-pop-ico">
                <ExternalLink size={17} aria-hidden="true" />
              </span>
              <span className="link-pop-txt">
                <span className="link-pop-title">{t(isDesktopApp ? 'link_menu.open_local_desktop' : 'link_menu.open_local')}</span>
                <span className="link-pop-sub">{t('link_menu.open_local_hint')}</span>
              </span>
            </a>
          )}

          <button type="button" role="menuitem" className={`link-pop-btn${claudeWarn ? ' is-warn-copy' : ''}`} onClick={pick(onCopy)}>
            <span className="link-pop-ico">
              <Copy size={16} aria-hidden="true" />
            </span>
            <span className="link-pop-txt">
              <span className="link-pop-title">{t('link_menu.copy')}</span>
              {claudeWarn && <span className="link-pop-sub is-warn-sub">{t('link_menu.claude_copy_hint')}</span>}
            </span>
          </button>

          {!bound && (
            <>
              <div className="link-pop-sep" role="separator" />
              <button type="button" role="menuitem" className="link-pop-btn is-bind" onClick={pick(onConfigure)}>
                <span className="link-pop-ico">
                  <Link2 size={16} aria-hidden="true" />
                </span>
                <span className="link-pop-txt">
                  <span className="link-pop-title">
                    {info.invalid
                      ? '默认指纹浏览器已失效'
                      : info.ambiguous
                        ? '选择默认指纹浏览器'
                        : '配置远程指纹浏览器'}
                  </span>
                  <span className="link-pop-sub">
                    {info.invalid
                      ? `原默认项（${info.configuredId}）不存在，点击前往重新选择`
                      : info.ambiguous
                        ? '存在多个浏览器身份，请先明确设置默认项'
                        : info.legacyPresent
                          ? '旧版密钥绑定已停用，请改用 Facet 服务器'
                          : '前往远程浏览器页面添加 Facet 服务器'}
                  </span>
                </span>
              </button>
            </>
          )}
        </div>
      </div>
    </>,
    document.body,
  );
}

/** 设置页“文件与浏览器”里的默认指纹浏览器卡片（取代旧 DevBan BrowserBindingCard）。 */
export function DefaultBrowserCard({ device = null, onOpenBrowser }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [state, setState] = useState(null);
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState(null);
  const { busy, run } = useAction();

  const load = useCallback(async (force = false) => {
    setLoading(true);
    setErr(null);
    try {
      const res = await fetchBrowserState(device, force);
      if (!res) throw new Error('无法加载远程浏览器状态');
      setState(res);
    } catch (ex) {
      setErr(ex);
    } finally {
      setLoading(false);
    }
  }, [device]);

  useEffect(() => {
    load(true);
  }, [load]);

  const info = resolveDefaultTarget(state);
  const builtinTargets = info.targets.filter((item) => item.kind === 'builtin');
  const profileTargets = info.targets.filter((item) => item.kind === 'profile');

  const updateDefault = (nextId) => {
    setErr(null);
    const client = device != null ? deviceApi(device) : api;
    run(async () => {
      try {
        await client.put('/browser/default', { profile_id: nextId || null });
        invalidateBrowserState(device);
        await load(true);
        toast(nextId ? '已更新默认指纹浏览器' : '已清除默认指纹浏览器');
      } catch (ex) {
        setErr(ex);
      }
    });
  };

  const openPage = () => {
    if (onOpenBrowser) onOpenBrowser();
    else goBrowserPage(false);
  };

  const rowHint = info.invalid
    ? `原默认项（${info.configuredId}）已失效，未自动切换到其他身份，请重新选择`
    : info.target
      ? info.target.kind === 'builtin'
        ? `当前默认：${info.target.id}（打开链接将通过受管工作区创建）`
        : `当前默认：${info.target.id}（独立指纹配置）`
      : info.ambiguous
        ? '当前有多个浏览器身份且未设置默认，链接菜单不会自动选择首项'
        : '尚未配置 Facet 服务器，前往远程浏览器页面添加后可选择默认身份';

  return (
    <Card
      id="fingerprint-browser"
      title={t('browser_bind.card_title')}
      sub="管理当前设备的默认 Facet 远程指纹浏览器，用于对话与终端中一键打开链接"
      actions={
        <div style={{ display: 'flex', gap: 6 }}>
          <Button variant="ghost" size="sm" icon={RefreshCw} busy={loading} onClick={() => load(true)}>
            {t('action.refresh')}
          </Button>
          <Button variant="ghost" size="sm" icon={ExternalLink} onClick={openPage}>
            打开远程浏览器
          </Button>
        </div>
      }
    >
      {info.legacyPresent && (
        <div
          role="status"
          style={{
            padding: '10px 12px',
            borderRadius: 8,
            background: 'var(--panel-2)',
            border: '1px solid var(--line)',
            fontSize: 12.5,
            lineHeight: 1.5,
            marginBottom: 10,
          }}
        >
          <strong>旧版 DevBan 绑定已停用：</strong>
          检测到遗留文件 <code>browser_binding.json</code>。旧托管模式与 <code>/api/browser-binding</code> 已下线，原文件不会被读取、修改或删除；请改用 Facet 服务器并在此选择默认浏览器（如需清理可手工删除原文件）。
        </div>
      )}

      {info.invalid && (
        <div
          role="alert"
          style={{
            padding: '10px 12px',
            borderRadius: 8,
            background: 'var(--panel-2)',
            border: '1px solid var(--danger, #e5534b)',
            fontSize: 12.5,
            lineHeight: 1.5,
            marginBottom: 10,
          }}
        >
          <strong>原默认浏览器已失效：</strong>
          配置项 <code>{info.configuredId}</code> 已不存在，系统不会自动回落到其他身份。请重新选择一个有效浏览器身份。
        </div>
      )}

      {info.targets.length === 0 ? (
        <Row label="尚未配置 Facet 浏览器" hint={rowHint}>
          <Button icon={Globe} onClick={openPage}>
            前往配置
          </Button>
        </Row>
      ) : (
        <Row label="默认指纹浏览器" hint={rowHint}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <Select
              value={info.defaultId}
              disabled={busy || loading}
              aria-label="默认指纹浏览器"
              onChange={(e) => updateDefault(e.target.value)}
            >
              {info.invalid && (
                <option value="" disabled>
                  原默认已失效（{info.configuredId}）— 请重选
                </option>
              )}
              {!info.invalid && info.targets.length > 1 && <option value="">未设置默认（不自动选择）</option>}
              {builtinTargets.length > 0 && (
                <optgroup label="服务器内置浏览器（工作区）">
                  {builtinTargets.map((item) => (
                    <option key={item.id} value={item.id}>
                      {item.name}
                    </option>
                  ))}
                </optgroup>
              )}
              {profileTargets.length > 0 && (
                <optgroup label="指纹配置">
                  {profileTargets.map((item) => (
                    <option key={item.id} value={item.id}>
                      {item.name}
                    </option>
                  ))}
                </optgroup>
              )}
            </Select>
            {info.targets.length === 1 && !info.invalid && !info.configuredId && info.defaultId && (
              <Button size="sm" variant="ghost" disabled={busy} onClick={() => updateDefault(info.defaultId)}>
                保存为显式默认
              </Button>
            )}
          </div>
        </Row>
      )}
      {err && <ErrorNote error={err} />}
    </Card>
  );
}

/** 设置页“通用”里的系统拦截开关：Claude 域名链接风控拦截（默认开启，关闭需二次确认）。 */
export function ClaudeLinkGuardCard() {
  const { t, i18n } = useTranslation();
  const { status, reload } = useStatus();
  const confirm = useConfirm();
  const toast = useToast();
  const { busy, error, run } = useAction();
  const enabled = status?.settings?.claude_link_guard !== false;
  const sep = i18n.language?.startsWith('en') ? ', ' : '、';

  const onToggle = async (next) => {
    if (!next) {
      const ok = await confirm({
        title: t('link_guard.disable_title'),
        body: <span className="link-guard-confirm">{t('link_guard.disable_body')}</span>,
        confirm: t('link_guard.disable_confirm'),
        danger: true,
      });
      if (!ok) return;
    }
    const res = await run(() => api.put('/settings', { claude_link_guard: next }));
    if (res) {
      reload();
      toast(t(next ? 'link_guard.enabled_toast' : 'link_guard.disabled_toast'));
    }
  };

  return (
    <Card id="claude-link-guard" title={t('link_guard.card_title')} sub={t('link_guard.card_desc')}>
      <Row
        label={<SyncLabel text={t('link_guard.toggle')} />}
        hint={
          enabled
            ? t('link_guard.state_on', { domains: CLAUDE_DOMAINS.slice(0, 3).join(sep) })
            : t('link_guard.state_off')
        }
      >
        <Switch checked={enabled} disabled={busy} onChange={onToggle} label={t('link_guard.toggle')} />
      </Row>
      <ErrorNote error={error} />
    </Card>
  );
}
