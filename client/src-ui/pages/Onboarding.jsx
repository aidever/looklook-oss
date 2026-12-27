// 四步网页初始化向导（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §12）：
// 1. 模型（配置 Claude / Codex / agy 账号或第三方接口 + AI 网络体检）
// 2. 地址（远程固定地址或公网 HTTPS + 可达性校验，供团队访问与飞书 OAuth 回调）
// 3. 飞书（扫码建应用 / 补权限 + 权限、主页、重定向 URL 自检）
// 4. 第一个项目（选已有目录或新建文档空间目录 + 可选绑定飞书群）
// 可随时跳过、断点续配，个人和团队都适用；保留 OnboardTracker / HomeScreenTip / useGuideShowsRemote 导出。
import Select from '../shared/Select.jsx';
import {
  Bot,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ExternalLink,
  FolderPlus,
  Globe,
  MessageSquare,
  RefreshCw,
  ShieldCheck,
  Smartphone,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useStatus } from '../App.jsx';
import { api } from '../shared/api.js';
import { errorText } from '../shared/i18n.js';
import { isTouch } from '../shared/KeyBar.jsx';
import { useRouter } from '../shared/router.jsx';
import { useSessions } from '../shared/sessions.jsx';
import { TipBar, useTip, useTips } from '../shared/tips.jsx';
import { Button, CopyButton, Note, QrCode, useToast } from '../shared/ui.jsx';
import { DiscoverDialog } from './Discover.jsx';
import './Onboarding.css';
import { useSessionUi } from './Sessions.jsx';
import { RemoteCard } from './Terminals.jsx';

const WIZARD_STEPS = [
  { id: 'model', icon: Bot },
  { id: 'address', icon: Globe },
  { id: 'feishu', icon: MessageSquare },
  { id: 'project', icon: FolderPlus },
];

const HIDE = 'onboard.hide';
const FOLD_KEY = 'looklook.onboard-fold';
const STEP_KEY = 'looklook.onboard-step';
const SKIP_KEY = 'looklook.onboard-skipped';

const notifyAllowed = () => typeof Notification !== 'undefined' && Notification.permission === 'granted';

/** 在手机上打开过、打开过任务页：在哪一页都记下。 */
export function OnboardTracker() {
  const tips = useTips();
  const { path } = useRouter();
  useEffect(() => {
    if (!tips.ready) return;
    if (isTouch()) tips.mark('step.phone');
    if (path === '/tasks') tips.mark('step.tasks');
    if (notifyAllowed()) tips.mark('step.notify');
  }, [tips.ready, path]);
  return null;
}

function readBool(key) {
  try {
    return localStorage.getItem(key) === '1';
  } catch {
    return false;
  }
}

function readStep() {
  try {
    const v = Number(localStorage.getItem(STEP_KEY));
    return Number.isInteger(v) && v >= 0 && v < WIZARD_STEPS.length ? v : 0;
  } catch {
    return 0;
  }
}

function readSkipped() {
  try {
    const raw = JSON.parse(localStorage.getItem(SKIP_KEY) || '[]');
    return Array.isArray(raw) ? raw : [];
  } catch {
    return [];
  }
}

/** 提取可用于飞书回调与团队访问的 HTTPS 根地址（去掉末尾 /）。 */
function pickHttpsOrigin(status, conn) {
  const custom = (conn?.custom_urls ?? []).find((u) => typeof u === 'string' && u.startsWith('https://'));
  if (custom) return custom.replace(/\/+$/, '');
  const ep = (conn?.endpoints ?? []).find((e) => typeof e?.url === 'string' && e.url.startsWith('https://'));
  if (ep) return ep.url.replace(/\/+$/, '');
  const remote = status?.account?.user_host_url;
  if (typeof remote === 'string' && remote.startsWith('https://')) return remote.replace(/\/+$/, '');
  if (typeof window !== 'undefined' && window.location?.protocol === 'https:') {
    return window.location.origin.replace(/\/+$/, '');
  }
  return '';
}

/** 四步初始化向导卡片。 */
export function Onboarding({ onTry }) {
  const { t } = useTranslation();
  const tips = useTips();
  const s = useSessions();
  const ui = useSessionUi();
  const { status } = useStatus();
  const { navigate } = useRouter();
  const toast = useToast();

  const [fold, setFold] = useState(() => readBool(FOLD_KEY));
  const [stepIdx, setStepIdx] = useState(readStep);
  const [skipped, setSkipped] = useState(readSkipped);
  const [discover, setDiscover] = useState(false);

  // 各步实时状态与自检数据
  const [summary, setSummary] = useState(null);
  const [netBusy, setNetBusy] = useState(false);
  const [netResult, setNetResult] = useState(null);

  const [conn, setConn] = useState(null);
  const [addrBusy, setAddrBusy] = useState(false);
  const [addrChecked, setAddrChecked] = useState(null);
  const [showRemote, setShowRemote] = useState(false);

  const [notify, setNotify] = useState(null);
  const [scanBusy, setScanBusy] = useState(false);

  const [docName, setDocName] = useState('');
  const [docBusy, setDocBusy] = useState(false);
  const [homeDir, setHomeDir] = useState('');
  const [groups, setGroups] = useState([]);
  const [groupId, setGroupId] = useState('');
  const [bindBusy, setBindBusy] = useState(false);
  const [bindNote, setBindNote] = useState('');

  const hidden = !tips.ready || tips.has(HIDE);

  const loadNotify = useCallback(() => {
    api.get('/notify').then(setNotify).catch(() => {});
  }, []);

  const loadConn = useCallback(async () => {
    try {
      const c = await api.get('/connection');
      setConn(c);
      return c;
    } catch {
      return null;
    }
  }, []);

  useEffect(() => {
    if (hidden) return;
    api.get('/ai/summary').then(setSummary).catch(() => {});
    loadConn();
    loadNotify();
    api.get('/fs/list?path=').then((r) => setHomeDir(r?.home ?? '')).catch(() => {});
  }, [hidden, loadConn, loadNotify]);

  // 扫码建飞书应用进行中时定时轮询
  const scanning = notify?.register?.state === 'pending';
  useEffect(() => {
    if (hidden || !scanning) return undefined;
    const iv = setInterval(loadNotify, 2000);
    return () => clearInterval(iv);
  }, [hidden, scanning, loadNotify]);

  const httpsOrigin = pickHttpsOrigin(status, conn);
  const callbackUrl = httpsOrigin ? `${httpsOrigin}/__looklook/feishu/callback` : '';

  const acctTotal = (summary?.accounts?.claude ?? 0) + (summary?.accounts?.codex ?? 0) + (summary?.accounts?.agy ?? 0);
  const netOk = netResult ? netResult.items?.some((x) => x.status === 'ok') : null;
  const feishuCfg = Boolean(notify?.feishu?.app_id);
  const feishuBound = Boolean(notify?.feishu?.bound);
  const feishuConnected = Boolean(notify?.status?.connected);
  const hasProject = s.projects.length > 0;

  const doneMap = {
    model: tips.has('step.wiz_model') || (acctTotal > 0 && netOk !== false),
    address: tips.has('step.wiz_address') || Boolean(httpsOrigin),
    feishu: tips.has('step.wiz_feishu') || (feishuCfg && feishuBound),
    project: tips.has('step.project') || hasProject,
  };

  const allDone = WIZARD_STEPS.every((step) => doneMap[step.id] || skipped.includes(step.id));
  // Only an expanded project step with a configured bot needs the legacy
  // group picker. Many gateways intentionally omit this optional API.
  const showGroups = !hidden && !fold && !allDone && WIZARD_STEPS[stepIdx]?.id === 'project' && hasProject && feishuCfg;
  const groupAccount = showGroups ? notify.feishu.app_id : '';
  useEffect(() => {
    setGroups([]);
    if (!groupAccount) return;
    let active = true;
    api.get('/team').then((r) => {
      if (active) setGroups(Array.isArray(r?.groups_seen) ? r.groups_seen : []);
    }).catch(() => {});
    return () => { active = false; };
  }, [groupAccount]);

  useEffect(() => {
    if (hidden) return;
    const newly = [];
    if (acctTotal > 0 && netOk === true && !tips.has('step.wiz_model')) newly.push('step.wiz_model');
    if (httpsOrigin && !tips.has('step.wiz_address')) newly.push('step.wiz_address');
    if (feishuCfg && feishuBound && !tips.has('step.wiz_feishu')) newly.push('step.wiz_feishu');
    if (hasProject && !tips.has('step.project')) newly.push('step.project');
    if (newly.length) tips.mark(...newly);
  }, [hidden, acctTotal, netOk, httpsOrigin, feishuCfg, feishuBound, hasProject]);

  if (hidden) return null;

  const completedCount = WIZARD_STEPS.filter((x) => doneMap[x.id]).length;

  const setStep = (idx) => {
    const clamped = Math.max(0, Math.min(WIZARD_STEPS.length - 1, idx));
    setStepIdx(clamped);
    try {
      localStorage.setItem(STEP_KEY, String(clamped));
    } catch {
      /* ignore */
    }
  };

  const toggleFold = () => {
    const next = !fold;
    setFold(next);
    try {
      localStorage.setItem(FOLD_KEY, next ? '1' : '0');
    } catch {
      /* ignore */
    }
  };

  const skipStep = (id) => {
    const next = skipped.includes(id) ? skipped : [...skipped, id];
    setSkipped(next);
    try {
      localStorage.setItem(SKIP_KEY, JSON.stringify(next));
    } catch {
      /* ignore */
    }
    if (stepIdx < WIZARD_STEPS.length - 1) setStep(stepIdx + 1);
  };

  const hideWizard = () => tips.mark(HIDE);

  // Step 1: AI 网络体检
  const runNetCheck = async () => {
    setNetBusy(true);
    try {
      const r = await api.post('/ai/network-check');
      setNetResult(r);
      if (r?.items?.some((x) => x.status === 'ok')) {
        tips.mark('step.wiz_model');
      }
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setNetBusy(false);
    }
  };

  // Step 2: 地址自检
  const checkAddress = async () => {
    setAddrBusy(true);
    try {
      const c = await loadConn();
      const origin = pickHttpsOrigin(status, c);
      if (!origin) {
        setAddrChecked({ ok: false, reason: t('ops.wiz_addr_none') });
      } else {
        setAddrChecked({ ok: true, origin });
        tips.mark('step.wiz_address');
      }
    } finally {
      setAddrBusy(false);
    }
  };

  // Step 3: 扫码建飞书应用 / 补权限
  const startFeishuScan = async (update = false) => {
    setScanBusy(true);
    try {
      await api.post('/notify/feishu/register', { update });
      loadNotify();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setScanBusy(false);
    }
  };

  const cancelFeishuScan = async () => {
    setScanBusy(true);
    try {
      await api.del('/notify/feishu/register');
      loadNotify();
    } catch {
      /* ignore */
    } finally {
      setScanBusy(false);
    }
  };

  // Step 4: 新建文档空间目录并加入项目
  const createDocSpace = async (e) => {
    e.preventDefault();
    const clean = docName.trim().replace(/[\\/]/g, '');
    if (!clean || !homeDir) return;
    setDocBusy(true);
    try {
      const r = await api.post('/fs/mkdir', { path: homeDir, name: clean });
      const dir = r?.path || `${homeDir.replace(/[\\/]+$/, '')}/${clean}`;
      await s.addProjects(null, [{ workdir: dir }]);
      tips.mark('step.project');
      setDocName('');
      toast(t('ops.wiz_doc_created', { name: clean }), 'ok');
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setDocBusy(false);
    }
  };

  // Step 4: 可选绑定飞书群（后端群绑定接口若未启用则优雅降级提示）
  const bindFeishuGroup = async () => {
    const project = s.projects[0]?.workdir;
    const chat = groupId.trim();
    if (!project || !chat) return;
    setBindBusy(true);
    setBindNote('');
    try {
      await api.post('/feishu/groups/bind', { project, chat_id: chat });
      toast(t('ops.wiz_group_bound'), 'ok');
      setBindNote(t('ops.wiz_group_bound'));
    } catch (err) {
      if (err?.status === 404 || err?.code === 'NOT_FOUND') {
        setBindNote(t('ops.wiz_group_fallback'));
      } else {
        toast(errorText(t, err), 'error');
      }
    } finally {
      setBindBusy(false);
    }
  };

  if (allDone && completedCount > 0) {
    return (
      <div className="onboard onboard-done">
        <Check size={16} aria-hidden="true" />
        <span className="grow">{t('onboard.all_done')}</span>
        {onTry && (
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => onTry(t('onboard.ai.sample'))}>
            {t('onboard.ai.go')}
          </button>
        )}
        <button type="button" className="btn btn-ghost btn-sm" onClick={() => setDiscover(true)}>
          {t('discover.open')}
        </button>
        <button type="button" className="btn btn-plain btn-icon" onClick={hideWizard} aria-label={t('onboard.hide')} title={t('onboard.hide')}>
          <X size={15} />
        </button>
        <DiscoverDialog open={discover} onClose={() => setDiscover(false)} />
      </div>
    );
  }

  const cur = WIZARD_STEPS[stepIdx];
  const CurIcon = cur.icon;
  const reg = notify?.register;
  const regPending = reg?.state === 'pending' && reg.expires_at > Date.now();
  const touch = isTouch();

  return (
    <section className="onb-wiz" aria-label={t('ops.wiz_title')}>
      <button type="button" className="onb-wiz-head" onClick={toggleFold} aria-expanded={!fold}>
        <b className="grow">{t('ops.wiz_title')}</b>
        <span className="onboard-count">
          {completedCount}/{WIZARD_STEPS.length}
        </span>
        <ChevronDown size={16} className={`onboard-chev ${fold ? '' : 'open'}`} aria-hidden="true" />
      </button>

      {!fold && (
        <>
          <p className="onboard-lead">{t('ops.wiz_lead')}</p>
          <div className="onb-stepper" role="tablist" aria-label={t('ops.wiz_title')}>
            {WIZARD_STEPS.map((st, idx) => {
              const isDone = doneMap[st.id];
              const isActive = idx === stepIdx;
              return (
                <button
                  key={st.id}
                  type="button"
                  role="tab"
                  aria-selected={isActive}
                  className={`onb-tab ${isActive ? 'active' : ''} ${isDone ? 'done' : ''}`}
                  onClick={() => setStep(idx)}
                >
                  <span className="onb-num" aria-hidden="true">
                    {isDone ? <Check size={12} /> : idx + 1}
                  </span>
                  <span className="ellipsis">{t(`ops.wiz_${st.id}_short`)}</span>
                </button>
              );
            })}
          </div>

          <div className="onb-pane" role="tabpanel">
            <div className="onb-pane-head">
              <div className="onb-pane-title">
                <CurIcon size={16} aria-hidden="true" />
                <b>{t(`ops.wiz_${cur.id}_title`)}</b>
              </div>
              <span className={`badge ${doneMap[cur.id] ? 'badge-ok' : ''}`}>
                {doneMap[cur.id] ? t('ops.wiz_done') : skipped.includes(cur.id) ? t('ops.wiz_skipped') : t('ops.wiz_todo')}
              </span>
            </div>
            <p className="small muted" style={{ margin: 0 }}>
              {t(`ops.wiz_${cur.id}_desc`)}
            </p>

            {/* 第 1 步：模型配置 + AI 网络体检 */}
            {cur.id === 'model' && (
              <>
                <div className="onb-checks">
                  <div className="onb-check-row">
                    <span className={`onb-dot ${acctTotal > 0 ? 'ok' : 'warn'}`} />
                    <span className="grow">
                      {t('ops.wiz_model_accounts', {
                        claude: summary?.accounts?.claude ?? 0,
                        codex: summary?.accounts?.codex ?? 0,
                        agy: summary?.accounts?.agy ?? 0,
                      })}
                    </span>
                  </div>
                  <div className="onb-check-row">
                    <span className={`onb-dot ${netResult ? (netOk ? 'ok' : 'bad') : 'warn'}`} />
                    <span className="grow">
                      {!netResult
                        ? t('ops.wiz_model_net_idle')
                        : netOk
                          ? t('ops.wiz_model_net_ok', {
                              ok: netResult.items.filter((x) => x.status === 'ok').length,
                              total: netResult.items.length,
                            })
                          : t('ops.wiz_model_net_fail')}
                    </span>
                  </div>
                </div>
                <div className="onb-actions">
                  <Button variant="primary" className="btn-sm" onClick={() => navigate('/ai#claude')}>
                    {t('ops.wiz_model_config')}
                  </Button>
                  <Button variant="secondary" className="btn-sm" icon={RefreshCw} busy={netBusy} onClick={runNetCheck}>
                    {t('ops.wiz_model_check')}
                  </Button>
                </div>
              </>
            )}

            {/* 第 2 步：固定 HTTPS 地址 + 可达性校验 */}
            {cur.id === 'address' && (
              <>
                <div className="onb-checks">
                  <div className="onb-check-row">
                    <span className={`onb-dot ${httpsOrigin ? 'ok' : 'warn'}`} />
                    <span className="grow">{httpsOrigin ? t('ops.wiz_addr_ready', { url: httpsOrigin }) : t('ops.wiz_addr_none')}</span>
                  </div>
                  {callbackUrl && (
                    <div className="onb-url-box">
                      <span className="muted nowrap">{t('ops.wiz_addr_cb')}</span>
                      <code className="mono">{callbackUrl}</code>
                      <CopyButton text={callbackUrl} />
                    </div>
                  )}
                  {addrChecked && (
                    <Note kind={addrChecked.ok ? 'ok' : 'warn'}>
                      {addrChecked.ok ? t('ops.wiz_addr_verified', { url: addrChecked.origin }) : addrChecked.reason}
                    </Note>
                  )}
                </div>
                <div className="onb-actions">
                  <Button variant="primary" className="btn-sm" onClick={() => setShowRemote((v) => !v)}>
                    {t('ops.wiz_addr_remote')}
                  </Button>
                  <Button variant="secondary" className="btn-sm" onClick={() => navigate('/connection')}>
                    {t('ops.wiz_addr_https')}
                  </Button>
                  <Button variant="ghost" className="btn-sm" icon={ShieldCheck} busy={addrBusy} onClick={checkAddress}>
                    {t('ops.wiz_addr_verify')}
                  </Button>
                </div>
                {showRemote && (
                  <div className="onboard-extra">
                    <RemoteCard initialOpen />
                  </div>
                )}
              </>
            )}

            {/* 第 3 步：飞书扫码建应用 + 权限/主页/回调自检 */}
            {cur.id === 'feishu' && (
              <>
                <div className="onb-checks">
                  <div className="onb-check-row">
                    <span className={`onb-dot ${feishuCfg ? 'ok' : 'warn'}`} />
                    <span className="grow">{feishuCfg ? t('ops.wiz_feishu_app_ok') : t('ops.wiz_feishu_app_missing')}</span>
                  </div>
                  <div className="onb-check-row">
                    <span className={`onb-dot ${feishuBound && feishuConnected ? 'ok' : feishuCfg ? 'bad' : 'warn'}`} />
                    <span className="grow">
                      {feishuConnected ? t('ops.wiz_feishu_ws_ok') : feishuBound ? t('ops.wiz_feishu_ws_off') : t('ops.wiz_feishu_unbound')}
                    </span>
                  </div>
                  <div className="onb-check-row">
                    <span className={`onb-dot ${callbackUrl ? 'ok' : 'warn'}`} />
                    <span className="grow">{callbackUrl ? t('ops.wiz_feishu_url_ok') : t('ops.wiz_feishu_url_need')}</span>
                  </div>
                  {httpsOrigin && (
                    <div className="onb-url-box">
                      <span className="muted nowrap">{t('ops.wiz_feishu_home')}</span>
                      <code className="mono">{httpsOrigin}/</code>
                      <CopyButton text={`${httpsOrigin}/`} />
                    </div>
                  )}
                  {callbackUrl && (
                    <div className="onb-url-box">
                      <span className="muted nowrap">{t('ops.wiz_addr_cb')}</span>
                      <code className="mono">{callbackUrl}</code>
                      <CopyButton text={callbackUrl} />
                    </div>
                  )}
                </div>

                {regPending ? (
                  <div className="onb-scan">
                    {!touch && <QrCode text={reg.url} size={140} label={t('notify.scan_qr')} />}
                    <div className="stack" style={{ gap: 6, flex: 1, minWidth: 180 }}>
                      <b className="small">{t('notify.scan_title')}</b>
                      <span className="small muted">{t('notify.scan_body')}</span>
                      <div className="onb-actions">
                        <a className="btn btn-sm btn-primary" href={reg.url} target="_blank" rel="noopener noreferrer">
                          {t('notify.link_open')} <ExternalLink size={12} aria-hidden="true" />
                        </a>
                        <Button variant="ghost" className="btn-sm" busy={scanBusy} onClick={cancelFeishuScan}>
                          {t('action.cancel')}
                        </Button>
                      </div>
                    </div>
                  </div>
                ) : (
                  <div className="onb-actions">
                    <Button variant="primary" className="btn-sm" busy={scanBusy} onClick={() => startFeishuScan(feishuCfg)}>
                      {feishuCfg ? t('ops.wiz_feishu_update') : t('ops.wiz_feishu_scan')}
                    </Button>
                    <Button variant="secondary" className="btn-sm" onClick={() => navigate('/ai#notify')}>
                      {t('ops.wiz_feishu_open')}
                    </Button>
                    <Button variant="ghost" className="btn-sm" icon={RefreshCw} onClick={loadNotify}>
                      {t('ops.wiz_recheck')}
                    </Button>
                  </div>
                )}
              </>
            )}

            {/* 第 4 步：第一个项目（选已有目录或新建文档空间）+ 可选绑定飞书群 */}
            {cur.id === 'project' && (
              <>
                <div className="onb-checks">
                  <div className="onb-check-row">
                    <span className={`onb-dot ${hasProject ? 'ok' : 'warn'}`} />
                    <span className="grow">
                      {hasProject ? t('ops.wiz_proj_ready', { count: s.projects.length }) : t('ops.wiz_proj_none')}
                    </span>
                  </div>
                </div>
                <div className="onb-actions">
                  <Button variant="primary" className="btn-sm" icon={FolderPlus} onClick={() => ui.addProject()}>
                    {t('ops.wiz_proj_pick')}
                  </Button>
                </div>
                {homeDir && (
                  <form className="onb-inline-form" onSubmit={createDocSpace}>
                    <input
                      value={docName}
                      onChange={(e) => setDocName(e.target.value)}
                      placeholder={t('ops.wiz_doc_ph')}
                      maxLength={48}
                      aria-label={t('ops.wiz_doc_ph')}
                    />
                    <Button type="submit" variant="secondary" className="btn-sm" busy={docBusy} disabled={!docName.trim()}>
                      {t('ops.wiz_doc_create')}
                    </Button>
                  </form>
                )}
                {hasProject && feishuCfg && (
                  <div className="stack" style={{ gap: 6 }}>
                    <span className="small muted">{t('ops.wiz_group_hint')}</span>
                    <div className="onb-inline-form">
                      {groups.length > 0 ? (
                        <Select value={groupId} onChange={(e) => setGroupId(e.target.value)} aria-label={t('ops.wiz_group_pick')}>
                          <option value="">{t('ops.wiz_group_pick')}</option>
                          {groups.map((g) => (
                            <option key={g.chat_id ?? g} value={g.chat_id ?? g}>
                              {g.name ? `${g.name} (${g.chat_id})` : g.chat_id ?? g}
                            </option>
                          ))}
                        </Select>
                      ) : (
                        <input
                          value={groupId}
                          onChange={(e) => setGroupId(e.target.value)}
                          placeholder={t('ops.wiz_group_ph')}
                          aria-label={t('ops.wiz_group_ph')}
                        />
                      )}
                      <Button variant="secondary" className="btn-sm" busy={bindBusy} disabled={!groupId.trim()} onClick={bindFeishuGroup}>
                        {t('ops.wiz_group_bind')}
                      </Button>
                    </div>
                    {bindNote && <p className="small muted" style={{ margin: 0 }}>{bindNote}</p>}
                  </div>
                )}
              </>
            )}

            <div className="onb-nav">
              <div className="onb-actions">
                <Button variant="ghost" className="btn-sm" icon={ChevronLeft} disabled={stepIdx === 0} onClick={() => setStep(stepIdx - 1)}>
                  {t('ops.wiz_prev')}
                </Button>
                <button type="button" className="btn btn-plain btn-sm" onClick={() => skipStep(cur.id)}>
                  {t('ops.wiz_skip_step')}
                </button>
              </div>
              <div className="onb-nav-right">
                {stepIdx < WIZARD_STEPS.length - 1 ? (
                  <Button variant="primary" className="btn-sm" onClick={() => setStep(stepIdx + 1)}>
                    {t('ops.wiz_next')} <ChevronRight size={14} aria-hidden="true" />
                  </Button>
                ) : (
                  <Button variant="primary" className="btn-sm" onClick={hideWizard}>
                    {t('ops.wiz_finish')}
                  </Button>
                )}
              </div>
            </div>
          </div>

          <div className="onboard-foot">
            <button type="button" className="btn btn-plain btn-sm onboard-more" onClick={() => setDiscover(true)}>
              {t('discover.open')}
            </button>
            <button type="button" className="btn btn-plain btn-sm" onClick={hideWizard}>
              {t('onboard.skip')}
            </button>
          </div>
          <DiscoverDialog open={discover} onClose={() => setDiscover(false)} />
        </>
      )}
    </section>
  );
}

const standalone = () => window.matchMedia?.('(display-mode: standalone)').matches || window.navigator.standalone === true;

/** 手机浏览器里打开时说一次怎么加到主屏幕（已经从主屏幕打开的不说）。 */
export function HomeScreenTip() {
  const { t } = useTranslation();
  const [show, done] = useTip('mobile.homescreen', isTouch() && !standalone(), 1);
  if (!show) return null;
  const ios = /iPhone|iPad/i.test(navigator.userAgent);
  return (
    <TipBar icon={Smartphone} onDone={done} className="slist-tip">
      <p>{t(ios ? 'tips.homescreen.ios' : 'tips.homescreen.android')}</p>
    </TipBar>
  );
}

/** 开始页上单独的专属地址卡片：向导在、第二步还没配好时由向导负责展示，这里不重复。 */
export function useGuideShowsRemote() {
  const tips = useTips();
  return tips.ready && !tips.has(HIDE) && !tips.has('step.wiz_address');
}
