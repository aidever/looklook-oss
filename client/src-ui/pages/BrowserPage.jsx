// 独立远程指纹浏览器工作区：在 LookLook 进程内管理 Facet 服务器、指纹配置、默认浏览器选择与 AI 工作空间。
import Select from '../shared/Select.jsx';
import {
  Copy,
  Download,
  Ellipsis,
  Globe,
  Maximize2,
  Monitor,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  RotateCw,
  Server,
  Share2,
  Square,
  Trash2,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';

import WorkspacePanel from './WorkspacePanel.jsx';
import { browserViewerRoot, browserViewerSource, deviceApi, deviceTransport } from '../shared/api.js';
import { copyText as copy, showManualCopy } from '../shared/chatCopy.js';
import { consoleHost } from '../shared/consoleHost.js';
import { operateProfile, profileLabel, profileServer, profileState, viewerResolution } from '../shared/browserSession.js';
import './BrowserPage.css';
import { useDevices } from '../shared/devices.jsx';
import { browserTargets, invalidateBrowserState, resolveDefaultTarget } from '../shared/linkOpen.jsx';
import { Button, Card, ErrorNote, Modal, useAction, useConfirm, useToast } from '../shared/ui.jsx';

export default function BrowserPage() {
  const { selected, def } = useDevices();
  const device = selected || def;
  const route = deviceTransport(device);
  return <DeviceBrowser key={JSON.stringify([device, route.outer, route.shared])} selected={device} />;
}

function DeviceBrowser({ selected }) {
  const client = useMemo(() => deviceApi(selected), [selected]);
  const toast = useToast();
  const confirm = useConfirm();
  const { busy, run } = useAction();

  const [state, setState] = useState(null);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState(null);
  const [selectedId, setSelectedId] = useState('');
  const [aiOpen, setAiOpen] = useState(false);
  const [webSession, setWebSession] = useState(null);
  const [newProfileOpen, setNewProfileOpen] = useState(false);
  const [editProfile, setEditProfile] = useState(null);
  const [shareModalProfile, setShareModalProfile] = useState(null);
  const [serversOpen, setServersOpen] = useState(false);
  const [choosing, setChoosing] = useState(false);
  const [more, setMore] = useState(false);
  const [expanded, setExpanded] = useState(false);
  useEffect(() => {
    if (!webSession) setExpanded(false);
    setMore(false);
    setChoosing(false);
  }, [webSession]);
  useEffect(() => {
    if (!expanded) return;
    const leave = e => { if (e.key === 'Escape') setExpanded(false); };
    window.addEventListener('keydown', leave);
    return () => window.removeEventListener('keydown', leave);
  }, [expanded]);
  const frameWrapRef = useRef(null);
  const pending = useRef(null);
  const reads = useRef(0);
  const alive = useRef(false);
  useLayoutEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      reads.current++;
      pending.current = null;
    };
  }, []);

  const load = useCallback(
    async (silent = false) => {
      if (!alive.current) return;
      const seq = ++reads.current;
      if (!silent) setLoading(true);
      setErr(null);
      try {
        const res = await client.get('/browser/state');
        if (seq !== reads.current) return;
        setState(res);
        setWebSession(current => {
          if (!current) return null;
          const p = res?.profiles?.find(p => p.id === current.profileId);
          return p && profileServer(p) === current.server && profileState(p, res) !== 'stopped' ? current : null;
        });
        setSelectedId((prev) => {
          const targets = browserTargets(res);
          if (prev && targets.some((t) => t.id === prev)) return prev;
          if (res?.default_profile_id && targets.some((t) => t.id === res.default_profile_id)) {
            return res.default_profile_id;
          }
          // 多个无默认或失效默认时，不自动选首项
          return '';
        });
        return res;
      } catch (e) {
        if (seq === reads.current) setErr(e);
      } finally {
        if (seq === reads.current) setLoading(false);
      }
    },
    [client],
  );

  useEffect(() => {
    let wantWs = false;
    try {
      wantWs = new URLSearchParams(window.location.search).get('view') === 'workspace';
    } catch {
      wantWs = false;
    }
    setAiOpen(wantWs);
    setWebSession(null);
    load();
  }, [load]);

  const mode = state?.mode || 'none';
  const caps = state?.capabilities || {};
  const servers = state?.servers || [];
  const profiles = state?.profiles || [];
  const defaultInfo = useMemo(() => resolveDefaultTarget(state), [state]);
  const allTargets = defaultInfo.targets;
  const builtinTargets = useMemo(() => allTargets.filter((t) => t.kind === 'builtin'), [allTargets]);
  const activeTarget = allTargets.find((t) => t.id === selectedId) || null;
  const activeProfile = activeTarget?.kind === 'profile' ? profiles.find((p) => p.id === activeTarget.id) || null : null;
  const activeBuiltin = activeTarget?.kind === 'builtin' ? activeTarget : null;
  const activeId = activeProfile?.id || '';
  const status = profileState(activeProfile, state);
  const openLabel = status === 'stopped' ? '启动并打开' : caps.native_window ? '打开浏览器窗口' : '网页打开';
  const chooseTarget = (id) => {
    setChoosing(false);
    if (id === selectedId) return;
    pending.current = null;
    setWebSession(null);
    setSelectedId(id);
  };

  const setDefaultBrowser = (nextId) => {
    run(async () => {
      try {
        await client.put('/browser/default', { profile_id: nextId || null });
        invalidateBrowserState(selected);
        await load(true);
        toast(nextId ? '已更新默认指纹浏览器' : '已清除默认指纹浏览器', 'ok');
      } catch (e) {
        toast(
          e?.code === 'ROLE_FORBIDDEN'
            ? '仅设备拥有者可在界面设置默认浏览器'
            : e?.message || e?.code || '设置默认浏览器失败',
          'error',
        );
      }
    });
  };

  const copyText = async (text, label = '已复制到剪贴板') => {
    if (!text) return;
    if (await copy(text)) toast(label, 'ok');
    else showManualCopy(text);
  };

  const operate = (action) => {
    if (!activeId || busy || pending.current) return;
    const lease = consoleHost.mutationLease?.() || (() => true);
    const request = { action };
    pending.current = request;
    const valid = () => pending.current === request && lease();
    run(async () => {
      try {
        if (action === 'stop' || action === 'restart') {
          const verb = action === 'stop' ? '停止' : '重启';
          if (!await confirm({
            title: verb + '远程浏览器',
            body: `将${verb}「${activeProfile.name || activeId}」。其他连接也会中断，网页上未提交的输入可能丢失。`,
            confirm: verb,
            danger: true,
          })) return;
        }
        const perform = () => valid() && operateProfile({
          state, profile: activeProfile, action, valid, read: () => load(true),
          post: (path, body) => client.post(path, body),
          resolution: viewerResolution(window.innerWidth, window.innerHeight),
          viewerRoot: freshCaps => browserViewerRoot(selected, freshCaps),
        });
        // A legacy Looklook service cannot serialize launches for two tabs.
        const result = navigator.locks
          ? await navigator.locks.request('looklook.browser.' + JSON.stringify([selected, activeId]), { ifAvailable: true }, lock => {
            if (!lock) throw new Error('另一个窗口正在操作这个浏览器，请稍后刷新。');
            return perform();
          })
          : await perform();
        if (!result || !valid()) return;
        if (result.close) setWebSession(null);
        if (result.session) setWebSession(result.session);
        if (result.message) toast(result.message, 'ok');
        invalidateBrowserState(selected);
        await load(true);
      } catch (e) {
        if (!valid()) return;
        const messages = {
          BROWSER_CHANGED: '浏览器已变化，请刷新核对后再操作。',
          BROWSER_STOPPED: '浏览器已停止，请核对后再启动。',
          BROWSER_STATE_UNKNOWN: '无法核对浏览器状态，请检查服务器连接。',
          BRIDGE_UNAVAILABLE: '宿主机的网页画面未就绪，请检查桥接组件。',
          DEVICE_OFFLINE: '目标电脑不可用，请重新选择电脑。',
        };
        toast(messages[e?.code] || (e?.code ? '未能确认操作结果，请刷新核对。' : e?.message) || '操作失败', 'error');
      } finally {
        if (pending.current === request) pending.current = null;
      }
    });
  };

  const openWebView = () => operate('view');
  const connecting = busy && pending.current?.action === 'view';
  // This bridge is shared by all windows for one profile. Detach only this
  // viewer. The idle timeout releases the bridge after the last viewer.
  const closeWebView = () => setWebSession(null);

  const enterFullscreen = () => {
    const el = frameWrapRef.current;
    if (!el?.requestFullscreen) setExpanded(true);
    else el.requestFullscreen().catch(() => setExpanded(true));
  };

  const deleteProfile = async (p) => {
    const lease = consoleHost.mutationLease?.() || (() => true);
    const ok = await confirm({
      title: '删除指纹配置',
      body: `确定删除「${p.name || p.id}」？该操作无法撤销。`,
      confirm: '删除',
      danger: true,
    });
    if (!ok || !alive.current || !lease()) return;
    run(async () => {
      try {
        await client.del(`/browser/profiles/${encodeURIComponent(p.id)}`);
        if (webSession?.profileId === p.id) setWebSession(null);
        invalidateBrowserState(selected);
        await load(true);
        toast('已删除配置', 'ok');
      } catch (e) {
        toast(e?.message || e?.code || '删除失败', 'error');
      }
    });
  };

  if (loading && !state) {
    return (
      <div style={{ padding: 24, color: 'var(--muted)' }}>
        正在加载远程指纹浏览器状态…
      </div>
    );
  }

  return (
    <div className="browser-page" data-viewing={!!webSession || undefined} data-more={more || undefined} style={{ display: 'flex', flexDirection: 'column', height: '100%', minHeight: 0, overflow: 'hidden' }}>
      {/* 顶栏 */}
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 12,
          padding: '10px 16px',
          borderBottom: '1px solid var(--line)',
          background: 'var(--panel)',
          flexWrap: 'wrap',
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0 }}>
          <Globe size={18} />
          <strong style={{ fontSize: 15 }}>远程指纹浏览器</strong>
          {mode === 'standalone' && (
            <span className="browser-badge" style={{ fontSize: 12, padding: '2px 8px', borderRadius: 999, background: 'var(--brand-soft)', color: 'var(--brand)' }}>
              独立管理
            </span>
          )}
          {activeProfile && (
            <span style={{ fontSize: 13, color: 'var(--muted)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
              {activeProfile.name || activeProfile.id}
              {' · ' + profileLabel(activeProfile, state)}
              {activeProfile.place?.country ? ` · ${activeProfile.place.country}${activeProfile.place.region ? `/${activeProfile.place.region}` : ''}` : ''}
            </span>
          )}
          {activeBuiltin && (
            <span style={{ fontSize: 13, color: 'var(--muted)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
              {activeBuiltin.name}
              {activeBuiltin.online ? ' · 在线（工作区）' : ' · 离线'}
            </span>
          )}
        </div>

        <div className="browser-controls">
          {!aiOpen && mode === 'standalone' && caps.manage_profiles && activeTarget && (
            <Button className="browser-choose" variant="ghost" disabled={busy} aria-expanded={choosing}
              onClick={() => setChoosing(v => !v)}>
              {choosing ? '返回画面' : '选择浏览器'}
            </Button>
          )}
          {mode === 'standalone' && !webSession && (
            <Button variant="secondary" disabled={busy} onClick={() => setAiOpen(v => !v)}>
              {aiOpen ? '返回浏览器' : 'AI 工作空间'}
            </Button>
          )}
          {!aiOpen && activeProfile && !webSession && (
            <Button disabled={busy} busy={connecting} onClick={openWebView}>
              {connecting ? '正在连接…' : <><Monitor size={14} /> {openLabel}</>}
            </Button>
          )}
          {webSession && (
            <>
              <Button variant="secondary" onClick={enterFullscreen}>
                <Maximize2 size={14} /> 全屏
              </Button>
              <Button variant="ghost" onClick={closeWebView}>
                <X size={14} /> 关闭画面
              </Button>
            </>
          )}
          <Button className="browser-more icon-only" variant="ghost" aria-label="更多浏览器操作"
            aria-expanded={more} onClick={() => setMore(v => !v)}>
            <Ellipsis size={17} />
          </Button>
          <div className="browser-settings">
            {!aiOpen && activeProfile && (
              <>
                {status !== 'running' ? (
                  <Button variant="ghost" disabled={busy || status !== 'stopped'} onClick={() => operate('start')}>
                    <Play size={14} /> 启动
                  </Button>
                ) : (
                  <>
                    <Button variant="ghost" disabled={busy} onClick={() => operate('restart')}>
                      <RotateCw size={14} /> 重启
                    </Button>
                    <Button variant="danger" disabled={busy} onClick={() => operate('stop')}>
                      <Square size={14} /> 停止
                    </Button>
                  </>
                )}
                {activeProfile.facet_link && (
                  <Button variant="ghost" onClick={() => copyText(activeProfile.facet_link, '已复制原生 facet:// 连接串')}>
                    <Copy size={14} /> 复制原生链接
                  </Button>
                )}
                {caps.manage_profiles && (
                  <Button variant="ghost" disabled={busy} onClick={() => setEditProfile(activeProfile)}>
                    <Pencil size={14} /> 编辑
                  </Button>
                )}
                {caps.share_tokens && (
                  <Button variant="ghost" disabled={busy} onClick={() => setShareModalProfile(activeProfile)}>
                    <Share2 size={14} /> 分享管理
                  </Button>
                )}
              </>
            )}
            {caps.manage_server && (
              <Button variant="ghost" disabled={busy} onClick={() => setServersOpen(true)}>
                <Server size={14} /> 服务器 ({servers.length})
              </Button>
            )}
            <Button variant="ghost" className="icon-only" aria-label="刷新浏览器状态" disabled={busy || loading} onClick={() => load(false)}>
              <RefreshCw size={14} />
            </Button>
          </div>
        </div>
      </div>

      {defaultInfo.legacyPresent && (
        <div
          role="status"
          style={{
            padding: '8px 16px',
            borderBottom: '1px solid var(--line)',
            background: 'var(--panel-2)',
            fontSize: 12.5,
            lineHeight: 1.5,
          }}
        >
          <strong>旧版 DevBan 浏览器绑定已停用：</strong>
          检测到遗留文件 <code>browser_binding.json</code>，旧托管模式与 <code>/api/browser-binding</code> 已下线。LookLook 不会读取、修改或删除原文件；请使用下方 Facet 服务器并设置默认浏览器（如需清理请手工删除该文件）。
        </div>
      )}

      {err && (
        <div style={{ padding: '8px 16px' }}>
          <ErrorNote error={err} />
        </div>
      )}

      {/* 主区域 */}
      {aiOpen && mode === 'standalone' ? (
        <WorkspacePanel key={selected ?? 'local'} client={client} device={selected} capabilities={caps}
          servers={servers} profiles={profiles} defaultId={state?.default_profile_id || ""} />
      ) : mode === 'none' ? (
        <div style={{ padding: 24, maxWidth: 640, margin: '0 auto', width: '100%', display: 'grid', gap: 16, minHeight: 0, overflowY: 'auto' }}>
          <h2 style={{ margin: 0, fontSize: 18 }}>配置独立 Facet 远程指纹浏览器</h2>
          {defaultInfo.invalid && (
            <Card>
              <div style={{ fontSize: 13, lineHeight: 1.5 }}>
                <strong>原默认浏览器已失效：</strong>
                之前设置的默认项（<code>{defaultInfo.configuredId}</code>）已不存在。添加 Facet 服务器后请重新设置默认浏览器。
              </div>
            </Card>
          )}
          <Card>
            <h3 style={{ marginTop: 0 }}>独立管理 Facet</h3>
            <p style={{ color: 'var(--muted)', fontSize: 13 }}>
              直接在 LookLook 进程内管理多台 <code>facet-server</code> 与多套指纹配置，支持内置默认浏览器工作区（<code>@serverID</code>）与自定义指纹配置；点击网页打开时按需拉起画面。
            </p>
            <Button variant="primary" onClick={() => setServersOpen(true)}>
              添加 Facet 服务器
            </Button>
          </Card>
          <ManagedLaneCard
            client={client}
            managed={state?.managed}
            onChanged={() => {
              invalidateBrowserState(selected);
              load(true);
            }}
          />
        </div>
      ) : (
        <div className="browser-main" data-choosing={caps.manage_profiles && (choosing || !activeTarget) || undefined}
          style={{ display: 'flex', flex: 1, minHeight: 0, overflow: 'hidden' }}>
          {/* 左侧：默认浏览器选择 + 服务器内置 Profile + 自定义指纹配置 */}
          {caps.manage_profiles && (
            <aside
              style={{
                width: 260,
                borderRight: '1px solid var(--line)',
                background: 'var(--panel)',
                display: 'flex',
                flexDirection: 'column',
                minHeight: 0,
              }}
            >
              <div style={{ padding: '10px 12px', borderBottom: '1px solid var(--line)', display: 'grid', gap: 6 }}>
                <label style={{ display: 'grid', gap: 4, fontSize: 12 }}>
                  <strong style={{ fontSize: 12.5 }}>默认浏览器（链接打开）</strong>
                  <Select
                    value={defaultInfo.defaultId}
                    disabled={busy}
                    aria-label="默认指纹浏览器"
                    onChange={(e) => setDefaultBrowser(e.target.value)}
                  >
                    {defaultInfo.invalid && (
                      <option value="" disabled>
                        原默认已失效（{defaultInfo.configuredId}）— 请重选
                      </option>
                    )}
                    {!defaultInfo.invalid && allTargets.length > 1 && <option value="">未设置默认（不自动选择）</option>}
                    {builtinTargets.length > 0 && (
                      <optgroup label="服务器内置浏览器（工作区）">
                        {builtinTargets.map((item) => (
                          <option key={item.id} value={item.id}>
                            {item.name}
                          </option>
                        ))}
                      </optgroup>
                    )}
                    {profiles.length > 0 && (
                      <optgroup label="指纹配置">
                        {profiles.map((p) => (
                          <option key={p.id} value={p.id}>
                            {p.name || p.id}
                          </option>
                        ))}
                      </optgroup>
                    )}
                  </Select>
                </label>
                {defaultInfo.invalid && (
                  <div style={{ fontSize: 11.5, color: 'var(--danger, #e5534b)', lineHeight: 1.4 }}>
                    原默认项已失效，未自动回落到其他身份，请明确重新选择。
                  </div>
                )}
                {defaultInfo.ambiguous && (
                  <div style={{ fontSize: 11.5, color: 'var(--muted)', lineHeight: 1.4 }}>
                    存在多个浏览器身份且未设置默认，不会自动选择首项。
                  </div>
                )}
                {allTargets.length === 1 && !defaultInfo.invalid && !defaultInfo.configuredId && defaultInfo.defaultId && (
                  <div style={{ fontSize: 11.5, color: 'var(--muted)', lineHeight: 1.4 }}>
                    唯一身份，当前自动作为默认。
                  </div>
                )}
              </div>

              <div style={{ flex: 1, overflowY: 'auto', display: 'flex', flexDirection: 'column', minHeight: 0 }}>
                {builtinTargets.length > 0 && (
                  <div style={{ borderBottom: '1px solid var(--line)' }}>
                    <div style={{ padding: '8px 12px', fontSize: 12, fontWeight: 600, color: 'var(--muted)' }}>
                      服务器内置浏览器 ({builtinTargets.length})
                    </div>
                    <div style={{ padding: '0 8px 8px', display: 'grid', gap: 6 }}>
                      {builtinTargets.map((item) => {
                        const active = item.id === selectedId;
                        const isDef = defaultInfo.defaultId === item.id;
                        return (
                          <div
                            key={item.id}
                            onClick={() => chooseTarget(item.id)}
                            role="button" tabIndex={0}
                            onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); chooseTarget(item.id); } }}
                            style={{
                              padding: '8px 10px',
                              borderRadius: 8,
                              cursor: 'pointer',
                              border: `1px solid ${active ? 'var(--brand)' : 'var(--line)'}`,
                              background: active ? 'var(--brand-soft)' : 'var(--panel-2)',
                              display: 'grid',
                              gap: 2,
                            }}
                          >
                            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 6 }}>
                              <span style={{ fontSize: 13, fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                                {item.name}
                              </span>
                              {isDef && (
                                <span style={{ fontSize: 10.5, padding: '1px 6px', borderRadius: 999, background: 'var(--brand-soft)', color: 'var(--brand)', flexShrink: 0 }}>
                                  默认
                                </span>
                              )}
                            </div>
                            <div style={{ fontSize: 11.5, color: 'var(--muted)' }}>
                              {item.id} · {item.online ? '工作区' : '离线'}
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                )}

                <div style={{ padding: '10px 12px', borderBottom: '1px solid var(--line)', display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                  <strong style={{ fontSize: 13 }}>指纹配置 ({profiles.length})</strong>
                  <Button size="sm" onClick={() => setNewProfileOpen(true)}>
                    <Plus size={14} /> 新建
                  </Button>
                </div>
                <div style={{ padding: 8, display: 'grid', gap: 6, alignContent: 'start' }}>
                  {profiles.length === 0 ? (
                    <div style={{ padding: 12, fontSize: 12.5, color: 'var(--muted)' }}>
                      还没有自定义指纹配置，可直接使用上方服务器内置浏览器，或点击「新建」。
                    </div>
                  ) : (
                    profiles.map((p) => {
                      const active = p.id === activeId;
                      const isDef = defaultInfo.defaultId === p.id;
                      return (
                        <div
                          key={p.id}
                          onClick={() => chooseTarget(p.id)}
                          style={{
                            padding: '8px 10px',
                            borderRadius: 8,
                            cursor: 'pointer',
                            border: `1px solid ${active ? 'var(--brand)' : 'var(--line)'}`,
                            background: active ? 'var(--brand-soft)' : 'var(--panel-2)',
                            display: 'flex',
                            alignItems: 'center',
                            justifyContent: 'space-between',
                            gap: 6,
                          }}
                        >
                          <div style={{ minWidth: 0, flex: 1 }} role="button" tabIndex={0}
                            onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); chooseTarget(p.id); } }}>
                            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                              <span style={{ fontSize: 13, fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                                {p.name || p.id}
                              </span>
                              {isDef && (
                                <span style={{ fontSize: 10.5, padding: '1px 6px', borderRadius: 999, background: 'var(--brand-soft)', color: 'var(--brand)', flexShrink: 0 }}>
                                  默认
                                </span>
                              )}
                            </div>
                            <div style={{ fontSize: 11.5, color: 'var(--muted)' }}>
                              {p.os || 'windows'} · {profileLabel(p, state)}
                            </div>
                          </div>
                          <button
                            type="button"
                            disabled={busy}
                            title="删除"
                            onClick={(e) => {
                              e.stopPropagation();
                              deleteProfile(p);
                            }}
                            style={{ border: 0, background: 'none', color: 'var(--muted)', cursor: 'pointer', padding: 4 }}
                          >
                            <Trash2 size={14} />
                          </button>
                        </div>
                      );
                    })
                  )}
                </div>
              </div>
            </aside>
          )}

          {/* 右侧主画布：内嵌 Selkies 网页查看器或引导卡片 */}
          <div ref={frameWrapRef} className={'browser-stage' + (expanded ? ' expanded' : '')} style={{ flex: 1, minWidth: 0, minHeight: 0, position: 'relative', background: '#0e1116', display: 'flex', flexDirection: 'column' }}>
            {expanded && (
              <Button variant="secondary" className="browser-restore" onClick={() => setExpanded(false)}>退出全屏</Button>
            )}
            {webSession ? (
              <iframe
                key={webSession.sessionId || webSession.webBase}
                src={browserViewerSource(webSession.webBase)}
                title="Remote Fingerprint Browser"
                allow="clipboard-read; clipboard-write; autoplay; fullscreen"
                style={{ width: '100%', height: '100%', border: 0, flex: 1, background: '#0e1116' }}
              />
            ) : activeBuiltin ? (
              <div style={{ flex: 1, display: 'flex', flexDirection: 'column', gap: 16, alignItems: 'center', justifyContent: 'center', padding: 24, background: 'var(--bg)', overflowY: 'auto' }}>
                <Card style={{ maxWidth: 520, width: '100%' }}>
                  <h3 style={{ marginTop: 0 }}>{activeBuiltin.name}</h3>
                  <div style={{ fontSize: 13, color: 'var(--muted)', display: 'grid', gap: 6, marginBottom: 16 }}>
                    <div>身份标识：<code>{activeBuiltin.id}</code>（服务器内置默认浏览器）</div>
                    <div>状态：{activeBuiltin.online ? '服务器在线' : '服务器离线'}</div>
                    {activeBuiltin.address && <div>服务器地址：<code>{activeBuiltin.address}</code></div>}
                    <div>
                      将其设为默认后，点击会话或终端链接会通过受管工作区接口创建空间并打开网址，不会访问已停用的托管服务。
                    </div>
                  </div>
                  <div style={{ display: 'flex', gap: 10, flexWrap: 'wrap' }}>
                    <Button variant="primary" onClick={() => setAiOpen(true)}>
                      打开 AI 工作空间
                    </Button>
                    {defaultInfo.defaultId !== activeBuiltin.id && (
                      <Button disabled={busy} onClick={() => setDefaultBrowser(activeBuiltin.id)}>
                        设为默认浏览器
                      </Button>
                    )}
                    {state?.client_releases_url && (
                      <Button onClick={() => window.open(state.client_releases_url, '_blank', 'noopener,noreferrer')}>
                        <Download size={14} /> 下载原生 Facet 客户端
                      </Button>
                    )}
                  </div>
                </Card>
                <div style={{ maxWidth: 520, width: '100%' }}>
                  <ManagedLaneCard
                    client={client}
                    managed={state?.managed}
                    onChanged={() => {
                      invalidateBrowserState(selected);
                      load(true);
                    }}
                  />
                </div>
              </div>
            ) : (
              <div style={{ flex: 1, display: 'flex', flexDirection: 'column', gap: 16, alignItems: 'center', justifyContent: 'center', padding: 24, background: 'var(--bg)', overflowY: 'auto' }}>
                <Card style={{ maxWidth: 520, width: '100%' }}>
                  <h3 style={{ marginTop: 0 }}>
                    {activeProfile
                      ? activeProfile.name || activeProfile.id
                      : defaultInfo.invalid
                        ? '默认浏览器已失效'
                        : '未选择浏览器配置'}
                  </h3>
                  {activeProfile ? (
                    <div style={{ fontSize: 13, color: 'var(--muted)', display: 'grid', gap: 6, marginBottom: 16 }}>
                      <div>状态：{profileLabel(activeProfile, state)}</div>
                      {activeProfile.device?.screen && <div>指纹屏幕：{activeProfile.device.screen}</div>}
                      {activeProfile.proxy && <div>代理出口：<code>{activeProfile.proxy}</code></div>}
                      {activeProfile.place?.timezone && <div>出口时区：{activeProfile.place.timezone}</div>}
                      {mode === 'standalone' && !caps.web_view && !caps.native_window && (
                        <div style={{ padding: 10, borderRadius: 8, background: 'var(--panel-2)', fontSize: 12, lineHeight: 1.5 }}>
                          <strong>网页查看未就绪：</strong>
                          {state?.bridge_deps ? (
                            <span>
                              缺少本机桥接组件（
                              {[
                                !state.bridge_deps.xvfb && 'Xvfb',
                                !state.bridge_deps.facet_client && 'facet-client',
                                !state.bridge_deps.selkies && 'selkies',
                              ]
                                .filter(Boolean)
                                .join(' / ')}
                              ）。可直接使用原生 Facet 客户端，或在宿主机安装 <code>xvfb pulseaudio facet-client selkies</code> 启用网页查看。
                            </span>
                          ) : (
                            <span>请安装本机网页桥接依赖或直接使用原生 Facet 客户端。</span>
                          )}
                        </div>
                      )}
                    </div>
                  ) : (
                    <p style={{ fontSize: 13, color: 'var(--muted)', marginBottom: 16, lineHeight: 1.5 }}>
                      {defaultInfo.invalid
                        ? `原默认配置（${defaultInfo.configuredId}）已不存在，为避免误用其他身份，系统不会自动切换。请在左侧明确选择并重新设为默认。`
                        : defaultInfo.ambiguous
                          ? '当前存在多个浏览器身份且未设置默认，请在左侧选择要查看的身份或设置默认浏览器。'
                          : '请在左侧选择服务器内置浏览器或指纹配置，也可以打开 AI 工作空间。'}
                    </p>
                  )}
                  <div style={{ display: 'flex', gap: 10, flexWrap: 'wrap' }}>
                    {activeProfile && (
                      <Button variant="primary" disabled={busy} busy={connecting} onClick={openWebView}>
                        {connecting ? '正在连接画面…' : <><Monitor size={14} /> {caps.native_window || status === 'stopped' ? openLabel : '在网页中打开画面'}</>}
                      </Button>
                    )}
                    {activeProfile && defaultInfo.defaultId !== activeProfile.id && (
                      <Button disabled={busy} onClick={() => setDefaultBrowser(activeProfile.id)}>
                        设为默认浏览器
                      </Button>
                    )}
                    {!activeProfile && servers.length > 0 && (
                      <Button variant="primary" onClick={() => setAiOpen(true)}>
                        打开 AI 工作空间
                      </Button>
                    )}
                    {activeProfile?.facet_link && (
                      <Button onClick={() => copyText(activeProfile.facet_link, '已复制原生 facet:// 连接串')}>
                        <Copy size={14} /> 复制原生 facet:// 链接
                      </Button>
                    )}
                    {state?.client_releases_url && (
                      <Button onClick={() => window.open(state.client_releases_url, '_blank', 'noopener,noreferrer')}>
                        <Download size={14} /> 下载原生 Facet 客户端
                      </Button>
                    )}
                  </div>
                </Card>
                <div style={{ maxWidth: 520, width: '100%' }}>
                  <ManagedLaneCard
                    client={client}
                    managed={state?.managed}
                    onChanged={() => {
                      invalidateBrowserState(selected);
                      load(true);
                    }}
                  />
                </div>
              </div>
            )}
          </div>
        </div>
      )}

      {/* 独立模式新建 Profile 弹窗 */}
      <NewProfileModal
        open={newProfileOpen}
        client={client}
        servers={servers}
        onClose={() => setNewProfileOpen(false)}
        onCreated={() => {
          invalidateBrowserState(selected);
          load(true);
        }}
      />

      {/* 独立模式编辑 Profile 弹窗 */}
      <EditProfileModal
        profile={editProfile}
        client={client}
        onClose={() => setEditProfile(null)}
        onSaved={() => {
          invalidateBrowserState(selected);
          load(true);
        }}
      />

      {/* 独立模式分享链接管理弹窗 */}
      <ShareTokensModal
        profile={shareModalProfile}
        client={client}
        onClose={() => setShareModalProfile(null)}
      />

      {/* 独立模式服务器管理弹窗 */}
      <ServersModal
        open={serversOpen}
        client={client}
        servers={servers}
        onClose={() => setServersOpen(false)}
        onChanged={() => {
          invalidateBrowserState(selected);
          load(true);
        }}
      />
    </div>
  );
}

function ManagedLaneCard({ client, managed, onChanged }) {
  const toast = useToast();
  const confirm = useConfirm();
  const { busy, run } = useAction();
  const [wsKey, setWsKey] = useState('default');
  const [err, setErr] = useState(null);

  const bins = managed?.binaries || {};
  const lanes = Array.isArray(managed?.lanes) ? managed.lanes : [];
  const tombstones = Array.isArray(managed?.tombstones) ? managed.tombstones : [];

  const laneStateLabels = {
    idle: '空闲',
    preflight_checking: '预检中',
    preflight_ready: '预检就绪',
    preflight_refused: '预检拒绝',
    enrollment_dispatching: '注册中',
    enrollment_rejected: '注册拒绝',
    enrolled: '已注册',
    result_unknown: '结果未知（已锁定）',
    starting_service: '启动中',
    startup_failed: '启动失败',
    running: '运行中',
    revoking: '撤销中',
    revoked: '已撤销',
  };

  const authorizeAndStart = (e) => {
    e?.preventDefault?.();
    const key = wsKey.trim();
    if (!/^[A-Za-z0-9_-]{1,64}$/.test(key)) {
      toast('工作空间标识仅允许字母、数字、下划线和连字符（1-64 位）', 'error');
      return;
    }
    setErr(null);
    run(async () => {
      try {
        const auth = await client.post(`/browser/managed/${encodeURIComponent(key)}/authorize`, {});
        if (!auth?.ticket) throw new Error('授权接口未返回有效票据');
        await client.post(`/browser/managed/${encodeURIComponent(key)}/start`, { ticket: auth.ticket });
        toast(`受管工作空间通道 ${key} 已启动`, 'ok');
        onChanged?.();
      } catch (ex) {
        setErr(ex);
        toast(ex?.message || ex?.code || '启动受管通道失败', 'error');
        onChanged?.();
      }
    });
  };

  const revokeLane = async (key) => {
    const ok = await confirm({
      title: '撤销受管通道',
      body: `确定撤销「${key}」？这将立即切断所有输入与实时画面，并终止关联的 facet-server 进程。`,
      confirm: '撤销',
      danger: true,
    });
    if (!ok) return;
    setErr(null);
    run(async () => {
      try {
        await client.post(`/browser/managed/${encodeURIComponent(key)}/revoke`, {});
        toast(`已撤销 ${key}`, 'ok');
        onChanged?.();
      } catch (ex) {
        setErr(ex);
      }
    });
  };

  const stopBarrier = async (key) => {
    const ok = await confirm({
      title: '触发停止屏障',
      body: `确定对「${key}」触发停止屏障？通道将立即阻断输入输出并停止服务。`,
      confirm: '触发',
      danger: true,
    });
    if (!ok) return;
    setErr(null);
    run(async () => {
      try {
        await client.post(`/browser/managed/${encodeURIComponent(key)}/stop-barrier`, {});
        toast(`已对 ${key} 触发停止屏障`, 'ok');
        onChanged?.();
      } catch (ex) {
        setErr(ex);
      }
    });
  };

  const reconcileTombstone = async (key, truth) => {
    const label = truth === 'confirmed_absent' ? '确认外部无残留' : '已手工清理外部残留';
    const ok = await confirm({
      title: '人工核验并解除锁定',
      body: `确认已完成对「${key}」的外部核验（${label}）？解除后才会允许重新启动。`,
      confirm: '解除锁定',
    });
    if (!ok) return;
    setErr(null);
    run(async () => {
      try {
        await client.post(`/browser/managed/${encodeURIComponent(key)}/reconcile`, {
          truth,
          note: `ui:${label}`,
        });
        toast(`已解除 ${key} 的锁定`, 'ok');
        onChanged?.();
      } catch (ex) {
        setErr(ex);
      }
    });
  };

  return (
    <Card>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, marginBottom: 8 }}>
        <h3 style={{ margin: 0, fontSize: 15 }}>受管 Facet 工作空间启动通道</h3>
        <span
          style={{
            fontSize: 11.5,
            padding: '2px 8px',
            borderRadius: 999,
            background: managed?.ready ? 'var(--ok-soft, #e6f6ed)' : 'var(--panel-2)',
            color: managed?.ready ? 'var(--ok, #12a150)' : 'var(--muted)',
          }}
        >
          {managed?.ready ? '二进制就绪' : '缺少二进制'}
        </span>
      </div>

      <div style={{ fontSize: 12.5, color: 'var(--muted)', display: 'grid', gap: 4, marginBottom: 10 }}>
        <div>
          facet-server：{bins.facet_server ? <code>{bins.server_source}</code> : '未检测到'}
          {' · '}
          facet-browser：{bins.facet_browser ? <code>{bins.browser_source}</code> : '未检测到'}
        </div>
        <div>闲置时零后台进程；启动前必须由拥有者显式签发短时票据。</div>
      </div>

      {err && (
        <div style={{ marginBottom: 10 }}>
          <ErrorNote error={err} />
        </div>
      )}

      {tombstones.length > 0 && (
        <div
          role="alert"
          style={{
            padding: '10px 12px',
            borderRadius: 8,
            background: 'var(--danger-soft, #fdecef)',
            color: 'var(--danger, #d9364f)',
            fontSize: 12.5,
            display: 'grid',
            gap: 8,
            marginBottom: 12,
          }}
        >
          <strong>检测到 ResultUnknown 锁定记录（已阻止自动重试）：</strong>
          {tombstones.map((t) => (
            <div key={t.workspace_key} style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              <div>
                <code>{t.workspace_key}</code>：{t.cause}
              </div>
              <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
                <Button size="sm" disabled={busy} onClick={() => reconcileTombstone(t.workspace_key, 'confirmed_absent')}>
                  确认无残留并解除
                </Button>
                <Button size="sm" disabled={busy} onClick={() => reconcileTombstone(t.workspace_key, 'cleaned_up_external')}>
                  已清理外部残留并解除
                </Button>
              </div>
            </div>
          ))}
        </div>
      )}

      {lanes.length > 0 && (
        <div style={{ display: 'grid', gap: 8, marginBottom: 12 }}>
          {lanes.map((l) => (
            <div
              key={l.workspace_key}
              style={{
                padding: '8px 10px',
                borderRadius: 8,
                background: 'var(--panel-2)',
                border: '1px solid var(--line)',
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
                flexWrap: 'wrap',
              }}
            >
              <div style={{ fontSize: 12.5, display: 'grid', gap: 2 }}>
                <div>
                  <strong>{l.workspace_key}</strong> · {laneStateLabels[l.state] || l.state}
                  {l.io_open ? ' · I/O 开启' : ' · I/O 关闭'}
                </div>
                <div style={{ fontSize: 11.5, color: 'var(--muted)' }}>
                  {l.endpoint ? <>监听 <code>{l.endpoint}</code></> : null}
                  {l.server_id ? <> · 服务器 <code>{l.server_id}</code></> : null}
                  {l.reason_code ? <> · 原因 <code>{l.reason_code}</code></> : null}
                  {l.error ? <> · 错误 <code>{l.error}</code></> : null}
                </div>
              </div>
              <div style={{ display: 'flex', gap: 6 }}>
                <Button size="sm" disabled={busy} onClick={() => stopBarrier(l.workspace_key)}>
                  停止屏障
                </Button>
                <Button size="sm" variant="danger" disabled={busy} onClick={() => revokeLane(l.workspace_key)}>
                  撤销
                </Button>
              </div>
            </div>
          ))}
        </div>
      )}

      <form onSubmit={authorizeAndStart} style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
        <input
          value={wsKey}
          onChange={(e) => setWsKey(e.target.value)}
          placeholder="workspace_key（如 default）"
          aria-label="受管工作空间标识"
          style={{ flex: 1, minWidth: 160 }}
        />
        <Button type="submit" variant="primary" size="sm" disabled={busy || !managed?.ready}>
          授权并启动
        </Button>
      </form>
    </Card>
  );
}

function NewProfileModal({ open, client, servers, onClose, onCreated }) {
  const toast = useToast();
  const { busy, run } = useAction();
  const [server, setServer] = useState('');
  const [name, setName] = useState('');
  const [os, setOs] = useState('windows');
  const [proxy, setProxy] = useState('');
  const [url, setUrl] = useState('');
  const [err, setErr] = useState(null);

  useEffect(() => {
    if (!open) return;
    setServer(servers[0]?.id || '');
    setName('');
    setOs('windows');
    setProxy('');
    setUrl('');
    setErr(null);
  }, [open, servers]);

  const submit = (e) => {
    e.preventDefault();
    setErr(null);
    run(async () => {
      try {
        await client.post('/browser/profiles', {
          server,
          name: name.trim(),
          os,
          proxy: proxy.trim() || undefined,
          url: url.trim() || undefined,
          geoip: true,
        });
        toast('已创建指纹配置', 'ok');
        onCreated?.();
        onClose();
      } catch (ex) {
        setErr(ex);
      }
    });
  };

  return (
    <Modal open={open} onClose={onClose} title="新建指纹配置">
      <form onSubmit={submit} style={{ display: 'grid', gap: 12 }}>
        {err && <ErrorNote error={err} />}
        <label style={{ display: 'grid', gap: 4, fontSize: 13 }}>
          <span>所属 Facet 服务器</span>
          <Select value={server} onChange={(e) => setServer(e.target.value)} required>
            {servers.map((s) => (
              <option key={s.id} value={s.id}>{s.name || s.id}</option>
            ))}
          </Select>
        </label>
        <label style={{ display: 'grid', gap: 4, fontSize: 13 }}>
          <span>配置名称</span>
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder="例如：美区工作号" required />
        </label>
        <label style={{ display: 'grid', gap: 4, fontSize: 13 }}>
          <span>模拟操作系统</span>
          <Select value={os} onChange={(e) => setOs(e.target.value)}>
            <option value="windows">Windows</option>
            <option value="macos">macOS</option>
            <option value="linux">Linux</option>
          </Select>
        </label>
        <label style={{ display: 'grid', gap: 4, fontSize: 13 }}>
          <span>代理地址（可选，如 socks5://127.0.0.1:1080）</span>
          <input value={proxy} onChange={(e) => setProxy(e.target.value)} placeholder="留空直连服务器出口" />
        </label>
        <label style={{ display: 'grid', gap: 4, fontSize: 13 }}>
          <span>启动页（可选）</span>
          <input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://..." />
        </label>
        <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8, marginTop: 8 }}>
          <Button type="button" onClick={onClose}>取消</Button>
          <Button type="submit" variant="primary" disabled={busy || !server}>创建</Button>
        </div>
      </form>
    </Modal>
  );
}

function EditProfileModal({ profile, client, onClose, onSaved }) {
  const toast = useToast();
  const { busy, run } = useAction();
  const [name, setName] = useState('');
  const [proxy, setProxy] = useState('');
  const [url, setUrl] = useState('');
  const [notes, setNotes] = useState('');
  const [err, setErr] = useState(null);

  useEffect(() => {
    if (!profile) return;
    setName(profile.name || '');
    setProxy(profile.proxy || '');
    setUrl(profile.url || '');
    setNotes(profile.notes || '');
    setErr(null);
  }, [profile]);

  const submit = (e) => {
    e.preventDefault();
    if (!profile) return;
    setErr(null);
    run(async () => {
      try {
        await client.patch(`/browser/profiles/${encodeURIComponent(profile.id)}`, {
          name: name.trim(),
          proxy: proxy.trim(),
          url: url.trim(),
          notes: notes.trim(),
        });
        toast('配置已更新（重启浏览器后生效）', 'ok');
        onSaved?.();
        onClose();
      } catch (ex) {
        setErr(ex);
      }
    });
  };

  return (
    <Modal open={Boolean(profile)} onClose={onClose} title={`编辑配置 · ${profile?.name || profile?.id || ''}`}>
      <form onSubmit={submit} style={{ display: 'grid', gap: 12 }}>
        {err && <ErrorNote error={err} />}
        <label style={{ display: 'grid', gap: 4, fontSize: 13 }}>
          <span>配置名称</span>
          <input value={name} onChange={(e) => setName(e.target.value)} required />
        </label>
        <label style={{ display: 'grid', gap: 4, fontSize: 13 }}>
          <span>代理地址（留空直连服务器出口）</span>
          <input value={proxy} onChange={(e) => setProxy(e.target.value)} placeholder="socks5://127.0.0.1:1080" />
        </label>
        <label style={{ display: 'grid', gap: 4, fontSize: 13 }}>
          <span>启动页</span>
          <input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://..." />
        </label>
        <label style={{ display: 'grid', gap: 4, fontSize: 13 }}>
          <span>备注</span>
          <input value={notes} onChange={(e) => setNotes(e.target.value)} placeholder="可选备注" />
        </label>
        <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8, marginTop: 8 }}>
          <Button type="button" onClick={onClose}>取消</Button>
          <Button type="submit" variant="primary" disabled={busy}>保存</Button>
        </div>
      </form>
    </Modal>
  );
}

function ShareTokensModal({ profile, client, onClose }) {
  const toast = useToast();
  const { busy, run } = useAction();
  const [tokens, setTokens] = useState([]);
  const [name, setName] = useState('');
  const [access, setAccess] = useState('use');
  const [err, setErr] = useState(null);

  const reload = useCallback(async () => {
    if (!profile) return;
    setErr(null);
    try {
      const list = await client.get(`/browser/profiles/${encodeURIComponent(profile.id)}/share-token`);
      setTokens(Array.isArray(list) ? list : []);
    } catch (ex) {
      setErr(ex);
    }
  }, [profile, client]);

  useEffect(() => {
    if (profile) {
      setName('');
      setAccess('use');
      reload();
    }
  }, [profile, reload]);

  const create = (e) => {
    e.preventDefault();
    if (!profile) return;
    setErr(null);
    run(async () => {
      try {
        const res = await client.post(`/browser/profiles/${encodeURIComponent(profile.id)}/share-token`, {
          name: name.trim() || `share-${Date.now()}`,
          access,
        });
        setName('');
        if (res?.link && await copy(res.link)) toast('已生成并复制分享链接', 'ok');
        else if (res?.link) showManualCopy(res.link);
        else toast('已生成分享链接', 'ok');
        await reload();
      } catch (ex) {
        setErr(ex);
      }
    });
  };

  const revoke = (tid) => {
    if (!profile) return;
    run(async () => {
      try {
        await client.del(`/browser/profiles/${encodeURIComponent(profile.id)}/share-token/${encodeURIComponent(tid)}`);
        toast('已撤销分享链接', 'ok');
        await reload();
      } catch (ex) {
        setErr(ex);
      }
    });
  };

  return (
    <Modal open={Boolean(profile)} onClose={onClose} title={`分享链接管理 · ${profile?.name || profile?.id || ''}`}>
      <div style={{ display: 'grid', gap: 14 }}>
        {err && <ErrorNote error={err} />}
        <form onSubmit={create} style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder="备注名（如：同事A）" style={{ flex: 1, minWidth: 140 }} />
          <Select value={access} onChange={(e) => setAccess(e.target.value)}>
            <option value="use">可操作 (use)</option>
            <option value="view">仅查看 (view)</option>
          </Select>
          <Button type="submit" variant="primary" disabled={busy}>生成链接</Button>
        </form>
        <div style={{ display: 'grid', gap: 8, maxHeight: 260, overflowY: 'auto' }}>
          {tokens.length === 0 ? (
            <div style={{ fontSize: 13, color: 'var(--muted)' }}>暂无分享链接。</div>
          ) : (
            tokens.map((t) => (
              <div key={t.id} style={{ padding: '8px 10px', borderRadius: 8, background: 'var(--panel-2)', display: 'grid', gap: 6 }}>
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                  <span style={{ fontSize: 13, fontWeight: 600 }}>
                    {t.name || t.id} · <code style={{ fontWeight: 400 }}>{t.access}</code>
                  </span>
                  <div style={{ display: 'flex', gap: 6 }}>
                    {t.link && (
                      <Button
                        size="sm"
                        onClick={async () => {
                          if (await copy(t.link)) toast('已复制分享链接', 'ok');
                          else showManualCopy(t.link);
                        }}
                      >
                        复制
                      </Button>
                    )}
                    <Button size="sm" variant="danger" disabled={busy} onClick={() => revoke(t.id)}>
                      撤销
                    </Button>
                  </div>
                </div>
                {t.link && <code style={{ fontSize: 11, color: 'var(--muted)', wordBreak: 'break-all' }}>{t.link}</code>}
              </div>
            ))
          )}
        </div>
        <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
          <Button onClick={onClose}>关闭</Button>
        </div>
      </div>
    </Modal>
  );
}

function ServersModal({ open, client, servers, onClose, onChanged }) {
  const toast = useToast();
  const { busy, run } = useAction();
  const [name, setName] = useState('');
  const [link, setLink] = useState('');
  const [err, setErr] = useState(null);

  const add = (e) => {
    e.preventDefault();
    setErr(null);
    run(async () => {
      try {
        await client.post('/browser/servers', { name: name.trim(), link: link.trim() });
        setName('');
        setLink('');
        toast('已添加 Facet 服务器', 'ok');
        onChanged?.();
      } catch (ex) {
        setErr(ex);
      }
    });
  };

  const remove = (sid) => {
    run(async () => {
      await client.del(`/browser/servers/${encodeURIComponent(sid)}`);
      toast('已移除服务器', 'ok');
      onChanged?.();
    });
  };

  return (
    <Modal open={open} onClose={onClose} title="Facet 服务器管理">
      <div style={{ display: 'grid', gap: 14 }}>
        {err && <ErrorNote error={err} />}
        <div style={{ display: 'grid', gap: 6 }}>
          {servers.length === 0 ? (
            <div style={{ fontSize: 13, color: 'var(--muted)' }}>暂无服务器，请在下方粘贴 <code>facet://</code> 主链接添加。</div>
          ) : (
            servers.map((s) => (
              <div key={s.id} style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', padding: '8px 10px', borderRadius: 8, background: 'var(--panel-2)' }}>
                <div>
                  <div style={{ fontSize: 13, fontWeight: 600 }}>{s.name || s.id}</div>
                  <div style={{ fontSize: 11.5, color: 'var(--muted)' }}>{s.address || s.server || ''}</div>
                </div>
                <Button size="sm" variant="danger" disabled={busy} onClick={() => remove(s.id)}>移除</Button>
              </div>
            ))
          )}
        </div>
        <form onSubmit={add} style={{ display: 'grid', gap: 10, borderTop: '1px solid var(--line)', paddingTop: 12 }}>
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder="服务器名称（如 US-VPS-1）" required />
          <input value={link} onChange={(e) => setLink(e.target.value)} placeholder="facet://TOKEN@HOST:7878?cert=..." required />
          <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
            <Button type="button" onClick={onClose}>关闭</Button>
            <Button type="submit" variant="primary" disabled={busy}>添加服务器</Button>
          </div>
        </form>
      </div>
    </Modal>
  );
}
