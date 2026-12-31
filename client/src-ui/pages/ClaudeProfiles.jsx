// 设置 → Claude Code 账号、Codex 配置：本机默认、另外登录的官方账号、第三方接口，选一个当默认。
// 新建的会话用默认的（开始页可以另选），之后切换默认不影响已经建好的会话。两个助手共用这里的组件，`agent` 区分。
// 官方账号的登录由 Claude Code 自己完成（后台运行 `claude auth login`，界面显示授权页地址、收授权码），看看不经手令牌。
// 第三方接口可以从“常见服务商”里选（model_presets.rs）：地址填好了，贴上 Key 就行，模型从 models.dev 的列表里选。
import { isRemoteLogin, loginProgress } from '../shared/codexLogin.js';
import { Check, CircleCheck, CircleX, ExternalLink, Gauge, KeyRound, ListRestart, LogIn, LogOut, Plus, Server, SlidersHorizontal, UserRound, Zap } from 'lucide-react';
import { createContext, useContext, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { ApiError, api as baseApi, isLocalDevice, rtcMode, selectedDevice } from '../shared/api.js';
import { clearProfileUsage, readProfileUsage, subscribeUsage, usageDeviceKey, writeProfileUsage } from '../shared/usageCache.js';
import { errorText } from '../shared/i18n.js';
import PopMenu from '../shared/PopMenu.jsx';
import { useRouter } from '../shared/router.jsx';
import { chatTime, formatTime } from '../shared/time.js';
import { Button, Card, CopyButton, ErrorNote, Field, FoldNote, Modal, Note, PasswordInput, Skeleton, Spinner, useAction, useConfirm, useLoad, useToast } from '../shared/ui.jsx';
import { Disclaimer, ProviderLogo } from './ModelProviders.jsx';
import Select from '../shared/Select.jsx';

// 账号是哪台电脑上的：设置页里是顶栏选中的那台；对话页里的“账号”弹窗（/login）是会话所在那台（deviceApi）
const ApiCtx = createContext(baseApi);
const useApi = () => useContext(ApiCtx);
export const ProfilesApi = ApiCtx.Provider;

const CUSTOM = 'custom';
// 本机的 Ollama（docs/PLAN_2026-10-27.md §4）：检测到才出现，一键填好地址和 Key，模型从已下载的里选
const OLLAMA = 'ollama';
const MODEL_KEYS = ['main', 'fable', 'opus', 'sonnet', 'haiku'];
// 每项对应的 Claude Code 环境变量（标签下面小字显示，名字长，单独一行可折行）
const MODEL_ENV = {
  main: 'ANTHROPIC_MODEL',
  fable: 'ANTHROPIC_DEFAULT_FABLE_MODEL',
  opus: 'ANTHROPIC_DEFAULT_OPUS_MODEL',
  sonnet: 'ANTHROPIC_DEFAULT_SONNET_MODEL',
  haiku: 'ANTHROPIC_DEFAULT_HAIKU_MODEL',
};

/** 服务商列出的模型里给 Claude 的一个家族挑一个：名字里带家族名的，版本号最大的那个 */
function guessModel(ids, family) {
  const hits = ids.filter((id) => id.toLowerCase().includes(family));
  return hits.sort((a, b) => b.localeCompare(a, undefined, { numeric: true }))[0] ?? '';
}

function TestProgress() {
  const { t } = useTranslation();
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const start = Date.now();
    const id = setInterval(() => setSeconds(Math.floor((Date.now() - start) / 1000)), 1000);
    return () => clearInterval(id);
  }, []);
  return seconds < 3 ? t('cprof.testing') : t('cprof.test_wait', { seconds });
}

/** 测试结果：每个档位一行，成功的写用时，失败的写服务商的原话 */
function TestResults({ agent, data, catalog }) {
  const { t } = useTranslation();
  if (data.error) return <Note kind="error">{t(data.error === 'claude_missing' ? 'cprof.test_no_claude' : 'cprof.test_failed', { error: data.error })}</Note>;
  const slotName = (slot) => {
    if (slot === 'main') return t('cprof.test_main');
    if (agent === 'codex') return catalog?.find((m) => m.value === slot)?.label ?? slot;
    return t(`cprof.model.${slot}`);
  };
  return (
    <ul className="cprof-test">
      {data.results.map((r) => (
        <li key={r.slot} className={r.ok ? 'ok' : 'bad'}>
          {r.ok ? <CircleCheck size={16} aria-label={t('cprof.test_ok')} /> : <CircleX size={16} aria-label={t('cprof.test_bad')} />}
          <span className="cprof-test-body">
            <b>{slotName(r.slot)}</b> <span className="mono small muted">{r.model ?? r.actual ?? t('cprof.test_unmapped')}</span>
            {r.ok ? <span className="small muted"> · {(r.ms / 1000).toFixed(1)}s</span> : <span className="cprof-test-err small">{r.error === 'timeout' ? t('cprof.test_timeout') : r.error}</span>}
          </span>
        </li>
      ))}
    </ul>
  );
}

// 每个助手的接口路径和文案前缀
const AGENTS = {
  claude: { base: '/claude-profiles', t: 'cprof', anchor: 'claude-accounts' },
  codex: { base: '/codex-profiles', t: 'xprof', anchor: 'codex-profiles' },
  agy: { base: '/agy-profiles', t: 'aprof', anchor: 'agy-accounts' },
};
const PRESET = 'preset:';

/** 配置优先显示自定义名称，其次是登录邮箱，最后使用本地化占位名 */
export function profileName(t, p, agent = 'claude') {
  return p.name || p.email || t(p.id === 'official' ? `${AGENTS[agent].t}.builtin` : agent === 'agy' ? 'aprof.unnamed' : 'cprof.unnamed');
}

/** models.dev 的价格（美元 / 百万 token）：“$1.2 / $4.2” */
function priceText(cost) {
  if (!cost) return '';
  const f = (n) => `$${Number(n.toFixed(n < 1 ? 3 : 2))}`;
  return `${f(cost.input ?? 0)} / ${f(cost.output ?? 0)}`;
}

/** 模型名输入框，下拉里是这家现在的模型（models.dev，带价格），也能自己填 */
function ModelInput({ id, value, onChange, available, placeholder }) {
  const { t } = useTranslation();
  const hit = available?.find((m) => m.id === value);
  return (
    <>
      <input className="mono" list={available?.length ? id : undefined} value={value} onChange={(e) => onChange(e.target.value)} maxLength={100} spellCheck={false} autoCapitalize="none" placeholder={placeholder} />
      {available?.length > 0 && (
        <datalist id={id}>
          {available.map((m) => (
            <option key={m.id} value={m.id}>
              {[m.name, priceText(m.cost)].filter(Boolean).join(' · ')}
            </option>
          ))}
        </datalist>
      )}
      {hit?.cost && <span className="field-hint">{t('cprof.price', { price: priceText(hit.cost) })}</span>}
    </>
  );
}

export function KindIcon({ p, size = 15 }) {
  const Icon = p.kind === 'api' ? Server : UserRound;
  return <Icon size={size} aria-hidden="true" />;
}

/** 官方账号的登录状态：每个单独问（`claude auth status` / `codex login status` 要一两秒）。`expired`：查用量时发现登录失效了 */
function LoginStatus({ s, err, expired, name, agent = 'claude' }) {
  const { t } = useTranslation();
  const notInstalledKey = agent === 'agy' ? 'aprof.not_installed' : agent === 'codex' ? 'xprof.not_installed' : 'cprof.not_installed';
  if (err || s?.error) return <span className="muted">{t(s?.error === 'not_installed' ? notInstalledKey : 'cprof.status_failed')}</span>;
  if (!s) return <span className="muted">{t('cprof.checking')}</span>;
  if (!s.logged_in || expired) return <span className="cprof-warn">{t(expired ? 'cprof.expired' : agent === 'codex' ? 'xprof.logged_out' : 'cprof.logged_out')}</span>;
  // 本机默认账号也可能是环境变量里的 Key（authMethod 不是 claude.ai）
  const who = s.email || (s.auth_method && s.auth_method !== 'claude.ai' ? t(`cprof.auth.${s.auth_method}`, { defaultValue: s.auth_method }) : '');
  return (
    <span>
      <Check size={14} style={{ verticalAlign: '-2px', color: 'var(--ok)' }} /> {who && who !== name ? who : t('cprof.logged_in')}
      {s.plan && <span className="muted"> · {String(s.plan).replace(/^\w/, (c) => c.toUpperCase())}</span>}
    </span>
  );
}

function compactTokens(n) {
  if (n >= 1e9) return `${(n / 1e9).toFixed(2)}B`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(1)}K`;
  return String(n ?? 0);
}

/** 查到的订阅用量：“5 小时 5% · 7 天 91%”，用得多的标黄，直接显示各周期重置时间；agy 另支持模型分组额度与本地今日/7天统计 */
function UsageLine({ limits }) {
  const { t } = useTranslation();
  const wins = [
    ['usage_5h', limits?.five_hour],
    ['usage_7d', limits?.seven_day],
  ].filter(([, w]) => w);
  const groups = (limits?.groups ?? []).filter((g) => g && typeof g.used === 'number');
  const localToday = limits?.local_stats?.today;
  const local7d = limits?.local_stats?.seven_day;
  const hasToday = Boolean(localToday && (localToday.requests > 0 || localToday.tokens > 0));
  const has7d = Boolean(local7d && (local7d.requests > 0 || local7d.tokens > 0));
  if (!wins.length && !groups.length && !hasToday && !has7d) return <span className="muted">{t('cprof.usage_empty')}</span>;
  const rows = new Map();
  const addWindow = (group, key, label, w) => {
    if (!rows.has(group)) rows.set(group, []);
    const at = chatTime(w.resets_at);
    rows.get(group).push(
      <span key={key} className={w.used > 85 ? 'cprof-warn' : 'muted'} title={at ? formatTime(w.resets_at) : undefined}>
        <strong>{label}</strong>{' '}
        <span className="cprof-reset">{at ? t('cprof.usage_reset', { at }) : t('cprof.usage_reset_unknown')}</span>
      </span>,
    );
  };
  for (const [key, w] of wins) {
    addWindow('', key, t(`cprof.${key}`, { used: Math.round(w.used) }), w);
  }
  for (const g of groups) {
    const used = Math.round(g.used);
    const label = g.window
      ? t(`cprof.usage_win_${g.window}`, { used, defaultValue: `${g.window} ${used}%` })
      : `${g.label || g.id} ${used}%`;
    addWindow(g.window ? g.group : '', g.id ?? g.label, label, g);
  }
  const extra = limits.extra;
  const summary = [
    hasToday && t('cprof.usage_today', { tokens: compactTokens(localToday.tokens), requests: localToday.requests }),
    has7d && t('cprof.usage_7d_local', { tokens: compactTokens(local7d.tokens) }),
    extra?.enabled && t('cprof.usage_extra', {
      used: extra.currency === 'USD' ? `$${(extra.used ?? 0).toFixed(2)}` : `${(extra.used ?? 0).toFixed(2)} ${extra.currency}`,
    }),
    limits.provider && t('cprof.usage_from', { provider: limits.provider }),
  ].filter(Boolean).join(' · ');
  return (
    <>
      {Array.from(rows, ([group, windows]) => (
        <span className="cprof-quota" key={group}>
          {group && <strong>{group}</strong>}
          <span className="cprof-windows">{windows}</span>
        </span>
      ))}
      {summary && <span className="muted">{summary}</span>}
    </>
  );
}

/** 登录失败时 Claude Code / agy 说的话：授权码被拒（400）换成能照着做的说明 */
function loginError(t, st) {
  if (st.error === 'CODEX_LOGIN_EXPIRED') return t('error:CODEX_LOGIN_EXPIRED');
  if (!st.error) return t('cprof.login_failed');
  if (st.error === 'CODEX_LOGIN_CONFIRM_TIMEOUT') return t('error:CODEX_LOGIN_CONFIRM_TIMEOUT');
  if (st.error === 'CODEX_LOGIN_DISCONNECTED') return t('error:CODEX_LOGIN_DISCONNECTED');
  if (/status code 400\b/.test(st.error)) return t('cprof.login_code_rejected');
  return t('cprof.login_failed_detail', { detail: st.error });
}

/**
 * 登录官方账号：Claude Code 在后台运行 `claude auth login`，Antigravity 在后台运行 `agy acp --login`。
 * 这里只显示授权页地址（旁边的按钮打开、复制），用户在浏览器登录后把授权码或回调链接贴回来。
 * `onClose(ok)`：登录成功时为 true。
 */
function LoginModal({ agent = 'claude', profile, onClose }) {
  const api = useApi();
  const { t } = useTranslation();
  const toast = useToast();
  const cfg = AGENTS[agent];
  const isAgy = agent === 'agy';
  const loginPath = `${cfg.base}/${profile.id}/login`;
  const poll = useRef(null);
  const [failures, setFailures] = useState(0);
  const paused = failures > 3;
  const [st, setSt] = useState(null);
  const [code, setCode] = useState('');
  const { busy, error, setError, run } = useAction();
  const start = () => {
    poll.current?.abort();
    setFailures(0);
    setSt(null);
    setCode('');
    run(async () => setSt(await api.post(loginPath, {})));
  };
  useEffect(start, [agent, profile.id]);
  // 等授权页地址、等换令牌的结果（工具自己打开了本机浏览器时，不用贴授权码也会完成）
  useEffect(() => {
    if (st?.state !== 'running' || busy || paused) return undefined;
    const ctrl = new AbortController();
    poll.current = ctrl;
    // 只重试查询，不重启登录或重发授权码。每次请求结束后才开始下一次倒计时。
    const timer = setTimeout(async () => {
      try {
        const r = await api.get(loginPath, { signal: ctrl.signal, deadline: 10000 });
        if (ctrl.signal.aborted) return;
        if (!['running', 'ok', 'failed'].includes(r?.state)) {
          setFailures((n) => n + 1);
          return;
        }
        setFailures(0);
        setSt(r);
      } catch (e) {
        if (ctrl.signal.aborted) return;
        if (e.status === 404) {
          // 进程已退出，原来的登录地址不能再用；保留弹窗里的地址和输入框，提示失败并允许重试。
          setFailures(0);
          setSt((prev) => (prev ? { ...prev, state: 'failed' } : { state: 'failed' }));
        } else {
          setFailures((n) => n + 1);
        }
      }
    }, 1500 * 2 ** Math.max(0, failures - 1));
    return () => {
      clearTimeout(timer);
      ctrl.abort();
    };
  }, [loginPath, st, busy, failures, paused]);
  useEffect(() => {
    if (st?.state !== 'ok') return;
    toast(t('cprof.login_done', { name: profileName(t, profile, agent) }));
    onClose(true);
  }, [st?.state]);
  const close = () => {
    poll.current?.abort();
    if (st?.state === 'running') api.del(loginPath).catch(() => {});
    onClose(false);
  };
  const submit = (e) => {
    e.preventDefault();
    if (busy || waiting || paused || st?.state !== 'running' || !code.trim()) return;
    poll.current?.abort();
    setFailures(0);
    setError(null);
    run(async () => setSt(await api.post(`${loginPath}/code`, { code: code.trim() })));
  };
  if (!isAgy) return (
    <Modal open onClose={close} title={t('cprof.login_title', { name: profileName(t, profile, agent) })}>
      <p>{t('cprof.local_login')}</p>
      {st?.command && <div className="cprof-url"><code className="mono">{st.command}</code><CopyButton text={st.command} /></div>}
      <ErrorNote error={error} />
      <div className="modal-actions">
        <Button variant="ghost" onClick={close}>{t('action.cancel')}</Button>
        <Button busy={busy} onClick={() => run(async () => {
          const result = await api.get(`${cfg.base}/${profile.id}/status`);
          if (result.logged_in) onClose(true);
          else toast(t('cprof.logged_out'), 'error');
        })}>{t('cprof.check_login')}</Button>
      </div>
    </Modal>
  );
  const waiting = st?.state === 'running' && st.code_sent;
  return (
    <Modal open onClose={close} title={profile.fresh ? t(isAgy ? 'aprof.add_official' : 'cprof.add_official') : t('cprof.login_title', { name: profileName(t, profile, agent) })}>
      {profile.fresh && <p className="small muted">{t(isAgy ? 'aprof.official_intro' : 'cprof.official_intro')}</p>}
      {!st && !error && <Skeleton height={80} />}
      {paused ? (
        <Note kind="error">
          {t('cprof.login_poll_paused')}{' '}
          <Button variant="secondary" onClick={() => setFailures(0)}>{t('cprof.login_poll_resume')}</Button>
        </Note>
      ) : failures > 0 && (
        <p className="muted small" role="status">{t('cprof.login_poll_retrying')}</p>
      )}
      {st?.state === 'running' && !st.url && !failures && (
        <p className="muted small">
          <Spinner size={14} /> {t(isAgy ? 'aprof.login_starting' : 'cprof.login_starting')}
        </p>
      )}
      {st?.url && st.state !== 'ok' && (
        <form onSubmit={submit}>
          <Field label={t('cprof.login_url')} hint={t(isAgy ? 'aprof.login_url_hint' : 'cprof.login_url_hint')}>
            <div className="cprof-url">
              <code className="mono">{st.url}</code>
              <span className="inline">
                <Button variant="secondary" icon={ExternalLink} onClick={() => window.open(st.url, '_blank', 'noopener')}>
                  {t('action.open')}
                </Button>
                <CopyButton text={st.url} variant="secondary" />
              </span>
            </div>
          </Field>
          <Field label={isAgy ? t('aprof.login_code_label') : 'Authentication Code'} hint={t(isAgy ? 'aprof.login_code_hint' : 'cprof.login_code_hint')}>
            <input className="mono" value={code} onChange={(e) => setCode(e.target.value)} autoComplete="off" spellCheck={false} autoCapitalize="none" disabled={st.state !== 'running' || waiting} autoFocus />
          </Field>
          {st.state === 'failed' && <Note kind="warn">{loginError(t, st)}</Note>}
          <ErrorNote error={error} />
          <div className="modal-actions">
            <Button variant="ghost" onClick={close}>
              {t('action.cancel')}
            </Button>
            {st.state === 'failed' ? (
              <Button onClick={start} busy={busy}>
                {t('cprof.login_retry')}
              </Button>
            ) : (
              <Button type="submit" busy={busy || (waiting && !paused)} disabled={paused || !code.trim()}>
                {t('cprof.login_submit')}
              </Button>
            )}
          </div>
        </form>
      )}
      {(!st?.url || st.state === 'ok') && (
        <>
          {st?.state === 'failed' && <Note kind="warn">{loginError(t, st)}</Note>}
          <ErrorNote error={error} />
          <div className="modal-actions">
            <Button variant="ghost" onClick={close}>
              {t('action.cancel')}
            </Button>
            {(st?.state === 'failed' || error) && (
              <Button onClick={start} busy={busy}>
                {t('cprof.login_retry')}
              </Button>
            )}
          </div>
        </>
      )}
    </Modal>
  );
}

/**
 * Codex 官方账号登录弹窗：支持三种方式切换
 * - `browser`：浏览器在线 OAuth，支持远程回填 `http://localhost:…` / `http://127.0.0.1:…` 回调链接（类似 sub2api）
 * - `device`：ChatGPT 设备码登录
 * - `api_key`：OpenAI API Key
 */
function CodexLoginModal({ profile, onClose }) {
  const api = useApi();
  const { t } = useTranslation();
  const toast = useToast();
  const base = AGENTS.codex.base;
  const [mode, setMode] = useState('browser');
  const [st, setSt] = useState(null);
  const [callbackUrl, setCallbackUrl] = useState('');
  const [apiKey, setApiKey] = useState('');
  const [manualOpen, setManualOpen] = useState(() => isRemoteLogin(rtcMode));
  const [checking, setChecking] = useState(false);
  const { busy, error, setError, run } = useAction();
  const stRef = useRef(st);
  stRef.current = st;
  const genRef = useRef(0);
  const lastPollAt = useRef(0);

  const cancelAttempt = (cur = stRef.current) => {
    if (cur?.state === 'running' && cur.login_id) {
      api.del(`${base}/${profile.id}/login?login_id=${encodeURIComponent(cur.login_id)}`).catch(() => {});
    }
  };

  const start = (how) => {
    const gen = ++genRef.current;
    cancelAttempt();
    setError(null);
    setSt(null);
    setCallbackUrl('');
    run(async () => {
      const r = await api.post(`${base}/${profile.id}/login`, { how });
      if (genRef.current !== gen) {
        if (r?.state === 'running' && r.login_id) {
          api.del(`${base}/${profile.id}/login?login_id=${encodeURIComponent(r.login_id)}`).catch(() => {});
        }
        return undefined;
      }
      setSt(r);
      return r;
    });
  };

  useEffect(() => {
    if (mode === 'browser' || mode === 'device') {
      start(mode);
    } else {
      genRef.current++;
      setError(null);
      cancelAttempt();
      setSt(null);
    }
  }, [mode, profile.id]);

  const pollOnce = async (manual = false) => {
    const cur = stRef.current;
    if (!cur || cur.state !== 'running' || !cur.login_id) return;
    const now = Date.now();
    if (!manual && now - lastPollAt.current < 400) return;
    lastPollAt.current = now;
    if (manual) setChecking(true);
    try {
      const r = await api.get(`${base}/${profile.id}/login`).catch((e) => (e?.status === 404 ? {} : null));
      if (stRef.current?.login_id !== cur.login_id) return;
      if (r) setSt((prev) => loginProgress(cur.login_id, r, prev));
    } finally {
      if (manual) setChecking(false);
    }
  };

  // 轮询登录状态（本机浏览器自动完成、或远程回填 / 设备码完成）；切回窗口（Alt+Tab）立即检查一次
  useEffect(() => {
    if (st?.state !== 'running' || busy) return undefined;
    let stopped = false;
    let timer;
    const tick = async () => {
      await pollOnce(false);
      if (stopped || stRef.current?.state !== 'running') return;
      timer = setTimeout(tick, stRef.current?.callback_sent ? 1200 : 1500);
    };
    timer = setTimeout(tick, st.callback_sent ? 1200 : 1500);
    const onBack = () => {
      if (document.visibilityState === 'visible') pollOnce(false);
    };
    document.addEventListener('visibilitychange', onBack);
    window.addEventListener('focus', onBack);
    return () => {
      stopped = true;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', onBack);
      window.removeEventListener('focus', onBack);
    };
  }, [st?.state, st?.login_id, st?.callback_sent, busy]);

  useEffect(() => {
    if (st?.state !== 'ok') return;
    toast(t('cprof.login_done', { name: profileName(t, profile, 'codex') }));
    onClose(true);
  }, [st?.state]);

  const close = () => {
    genRef.current++;
    cancelAttempt();
    onClose(false);
  };

  const submitCallback = (e) => {
    e.preventDefault();
    const cur = stRef.current;
    const u = callbackUrl.trim();
    if (!u || !cur?.login_id || cur.state !== 'running' || cur.callback_sent) return;
    setError(null);
    setManualOpen(true);
    run(async () => {
      const result = await api.post(`${base}/${profile.id}/login/callback`, { url: u });
      if (stRef.current?.login_id !== cur.login_id) return;
      setSt((prev) => loginProgress(cur.login_id, result, prev));
    });
  };

  const submitApiKey = (e) => {
    e.preventDefault();
    if (!apiKey.trim()) return;
    setError(null);
    run(async () => setSt(await api.post(`${base}/${profile.id}/login`, { how: 'api_key', api_key: apiKey.trim() })));
  };

  const verifying = st?.state === 'running' && st.callback_sent;

  return (
    <Modal open onClose={close} title={t('cprof.login_title', { name: profileName(t, profile, 'codex') })}>
      <div className="inline" style={{ gap: 6, marginBottom: 14, flexWrap: 'wrap' }}>
        <Button variant={mode === 'browser' ? 'primary' : 'secondary'} className="btn-sm" onClick={() => setMode('browser')} disabled={busy}>
          {t('chat.codex_login_browser')}
        </Button>
        <Button variant={mode === 'device' ? 'primary' : 'secondary'} className="btn-sm" onClick={() => setMode('device')} disabled={busy}>
          {t('chat.codex_login_device')}
        </Button>
        <Button variant={mode === 'api_key' ? 'primary' : 'secondary'} className="btn-sm" onClick={() => setMode('api_key')} disabled={busy}>
          {t('chat.codex_login_key')}
        </Button>
      </div>

      {mode === 'api_key' ? (
        <form onSubmit={submitApiKey}>
          <Field label="OpenAI API Key">
            <PasswordInput value={apiKey} onChange={(e) => setApiKey(e.target.value)} placeholder={t('chat.codex_login_key_ph')} autoFocus />
          </Field>
          <ErrorNote error={error} />
          <div className="modal-actions">
            <Button variant="ghost" onClick={close}>
              {t('action.cancel')}
            </Button>
            <Button type="submit" busy={busy} disabled={!apiKey.trim()}>
              {t('chat.codex_login_submit')}
            </Button>
          </div>
        </form>
      ) : (
        <>
          {!st && !error && (
            <p className="muted small">
              <Spinner size={14} /> {t('chat.codex_login_starting')}
            </p>
          )}
          {mode === 'browser' && st?.url && st.state !== 'ok' && (
            <>
              <Field label={t('cprof.login_url')} hint={t('chat.codex_login_browser_open')}>
                <div className="cprof-url">
                  <code className="mono">{st.url}</code>
                  <span className="inline">
                    <Button variant="primary" icon={ExternalLink} onClick={() => window.open(st.url, '_blank', 'noopener')}>
                      {t('chat.codex_login_open_browser')}
                    </Button>
                    <CopyButton text={st.url} variant="secondary" />
                  </span>
                </div>
              </Field>
              {st.state === 'running' && (
                <div className="codex-login-status" role="status" aria-live="polite">
                  <span className="small muted">
                    <Spinner size={14} /> {t(verifying ? 'chat.codex_login_verifying' : 'chat.codex_login_auto_wait')}
                  </span>
                  <Button type="button" variant="secondary" className="btn-sm" busy={checking} disabled={busy} onClick={() => pollOnce(true)}>
                    {t('chat.codex_login_check_now')}
                  </Button>
                </div>
              )}
              <details
                className="codex-login-fallback"
                open={manualOpen || Boolean(callbackUrl)}
                onToggle={(e) => setManualOpen(e.currentTarget.open)}
              >
                <summary>{t('chat.codex_login_callback_toggle')}</summary>
                <form onSubmit={submitCallback}>
                  <Field label={t('chat.codex_login_callback_label')} hint={t('chat.codex_login_callback_hint')}>
                    <input
                      className="mono"
                      type="text"
                      inputMode="url"
                      value={callbackUrl}
                      onChange={(e) => setCallbackUrl(e.target.value)}
                      placeholder={t('chat.codex_login_callback_ph')}
                      autoComplete="off"
                      autoCorrect="off"
                      spellCheck={false}
                      autoCapitalize="none"
                      enterKeyHint="done"
                      disabled={st.state !== 'running' || verifying || busy}
                    />
                  </Field>
                  <div className="inline">
                    <Button type="submit" variant="secondary" className="btn-sm" busy={busy || verifying} disabled={st.state !== 'running' || verifying || !callbackUrl.trim()}>
                      {t('chat.codex_login_callback_submit')}
                    </Button>
                  </div>
                </form>
              </details>
              {st.state === 'failed' && <Note kind="warn">{loginError(t, st)}</Note>}
              <ErrorNote error={error} />
              <div className="modal-actions">
                <Button variant="ghost" onClick={close}>
                  {t('action.cancel')}
                </Button>
                {(st.state === 'failed' || verifying) && (
                  <Button variant={st.state === 'failed' ? 'primary' : 'secondary'} onClick={() => start('browser')} busy={busy}>
                    {t('cprof.login_retry')}
                  </Button>
                )}
              </div>
            </>
          )}
          {mode === 'device' && st?.url && st.state !== 'ok' && (
            <>
              <Field label={t('cprof.login_url')} hint={t('chat.codex_login_open')}>
                <div className="cprof-url">
                  <code className="mono">{st.url}</code>
                  <span className="inline">
                    <Button variant="secondary" icon={ExternalLink} onClick={() => window.open(st.url, '_blank', 'noopener')}>
                      {t('action.open')}
                    </Button>
                    <CopyButton text={st.url} variant="secondary" />
                  </span>
                </div>
              </Field>
              {st.code && (
                <Field label={t('chat.codex_login_device')} hint={t('chat.codex_login_device_hint')}>
                  <div className="inline" style={{ alignItems: 'center', gap: 8 }}>
                    <code className="chat-login-code">{st.code}</code>
                    <CopyButton text={st.code} variant="secondary" />
                  </div>
                </Field>
              )}
              {st.state === 'failed' && <Note kind="warn">{loginError(t, st)}</Note>}
              <ErrorNote error={error} />
              <div className="modal-actions">
                <span className="small muted grow">
                  {st.state === 'running' && (
                    <>
                      <Spinner size={14} /> {t('chat.codex_login_wait')}
                    </>
                  )}
                </span>
                <Button variant="ghost" onClick={close}>
                  {t('action.cancel')}
                </Button>
                {st.state === 'failed' && (
                  <Button onClick={() => start('device')} busy={busy}>
                    {t('cprof.login_retry')}
                  </Button>
                )}
              </div>
            </>
          )}
          {(!st?.url || st.state === 'ok') && (
            <>
              {st?.state === 'failed' && <Note kind="warn">{loginError(t, st)}</Note>}
              <ErrorNote error={error} />
              <div className="modal-actions">
                <Button variant="ghost" onClick={close}>
                  {t('action.cancel')}
                </Button>
                {(st?.state === 'failed' || error) && (
                  <Button onClick={() => start(mode)} busy={busy}>
                    {t('cprof.login_retry')}
                  </Button>
                )}
              </div>
            </>
          )}
        </>
      )}
    </Modal>
  );
}

/** 改官方账号的名字（添加时不用起名字，登录成功后用邮箱） */
function OfficialForm({ agent = 'claude', initial, onClose, onSaved }) {
  const api = useApi();
  const { t } = useTranslation();
  const cfg = AGENTS[agent];
  const [name, setName] = useState(initial.name);
  // 本机默认账号：清空自定义名称后跟随登录邮箱
  const builtin = initial.id === 'official';
  const { busy, error, run } = useAction();
  const save = (e) => {
    e.preventDefault();
    run(async () => onSaved(await api.put(`${cfg.base}/${initial.id}`, { name })));
  };
  return (
    <Modal open onClose={onClose} title={t('cprof.rename')}>
      <form onSubmit={save}>
        <Field label={t('cprof.name')}>
          <input value={name} onChange={(e) => setName(e.target.value)} maxLength={40} placeholder={builtin ? initial.email || t(`${cfg.t}.builtin`) : t(agent === 'agy' ? 'aprof.name_ph_official' : 'cprof.name_ph_official')} required={!builtin} autoFocus />
        </Field>
        <ErrorNote error={error} />
        <div className="modal-actions">
          <Button variant="ghost" onClick={onClose}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" busy={busy} disabled={!builtin && !name.trim()}>
            {t('action.save')}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

/**
 * 第三方接口：平台推荐的服务商（含推广）、常见服务商的快速配置（贴上 Key 就行）或自己填地址；Key 只存在这台电脑上。
 * Claude Code 还能一键用本机的 Ollama。
 */
function ApiForm({ agent, initial, canRoute, accepted, onClose, onSaved }) {
  const api = useApi();
  const { t, i18n } = useTranslation();
  const confirm = useConfirm();
  const cfg = AGENTS[agent];
  const client = agent === 'codex' ? 'codex' : 'claude_code';
  const [data] = useLoad(() => api.get(`/model-providers?locale=${i18n.language}`).catch(() => ({ providers: [], error: 'x' })), [i18n.language]);
  const [presetData] = useLoad(() => api.get(`/model-presets?agent=${agent}&locale=${i18n.language}`).catch(() => ({ presets: [] })), [agent, i18n.language]);
  const providers = (data?.providers ?? []).filter((p) => p.clients.some((c) => c.client === client));
  const presets = presetData?.presets ?? [];
  const original = initial?.preset ? PRESET + initial.preset : (initial?.provider_id ?? CUSTOM);
  const [pick, setPick] = useState(original);
  const [accountTools, setAccountTools] = useState(Boolean(initial?.account_tools));
  const [relay, setRelay] = useState(Boolean(initial?.proxy?.enabled));
  const [outbound, setOutbound] = useState(initial?.proxy?.outbound ?? '');
  const route = { proxy: { enabled: relay, outbound: outbound.trim() }, account_tools: agent === 'claude' ? accountTools : undefined };
  const [native, setNative] = useState(initial ? Boolean(initial.native_models) : true);
  const nativeModels = pick !== OLLAMA && native;
  const [name, setName] = useState(initial?.name ?? '');
  const [baseUrl, setBaseUrl] = useState(initial && !initial.provider_id && !initial.preset ? initial.base_url : '');
  // Claude Code：四个档位；用快速配置时只问主模型和快速模型（Opus、Sonnet 档跟主模型）
  const [models, setModels] = useState(() => Object.fromEntries(MODEL_KEYS.map((k) => [k, initial?.models?.[k] ?? ''])));
  const [main, setMain] = useState(agent === 'codex' ? (initial?.model ?? '') : (initial?.models?.main ?? ''));
  const [fast, setFast] = useState(initial?.models?.haiku ?? '');
  const [key, setKey] = useState('');
  // Codex：模型对应（Codex 的模型名 → 服务商的）
  const [codexMap, setCodexMap] = useState(() => ({ ...(initial?.models ?? {}) }));
  // 服务商自己列出的模型（点“获取”后才有）；测试结果
  const [remote, setRemote] = useState(null);
  const [testRes, setTestRes] = useState(null);
  const fetchAct = useAction();
  const testAct = useAction();
  const [catalog] = useLoad(() => (agent === 'codex' ? api.get('/codex-profiles/catalog').then((r) => r.models, () => []) : Promise.resolve(null)), [agent]);
  // Key 放 x-api-key 头（ANTHROPIC_API_KEY）：Anthropic Console 的 Key（sk-ant-api…）只认这个，填进来时自动勾上
  const [xApiKey, setXApiKey] = useState(initial?.auth === 'api_key');
  const [agree, setAgree] = useState(false);
  const { busy, error, run } = useAction();
  const [local] = useLoad(() => (initial || agent !== 'claude' ? Promise.resolve(null) : api.get('/ollama').then((r) => r.ollama, () => null)), []);
  const [localModel, setLocalModel] = useState('');
  const ollama = pick === OLLAMA && local;
  const preset = pick?.startsWith(PRESET) ? presets.find((p) => PRESET + p.id === pick) : null;
  const changeProvider = (id) => {
    const restore = initial && id === original;
    const next = presets.find((p) => PRESET + p.id === id);
    setPick(id);
    setNative(restore ? Boolean(initial.native_models) : id === CUSTOM);
    setKey('');
    setXApiKey(Boolean(restore) && initial.auth === 'api_key');
    setMain(restore ? (initial.model ?? initial.models?.main ?? '') : (next?.models.main ?? ''));
    setFast(restore ? (initial.models?.haiku ?? '') : (next?.models.fast ?? ''));
    setModels(Object.fromEntries(MODEL_KEYS.map((k) => [k, restore ? (initial.models?.[k] ?? '') : ''])));
    setCodexMap(restore ? (initial.models ?? {}) : {});
  };
  useEffect(() => {
    setRemote(null);
    setTestRes(null);
    fetchAct.setError(null);
    testAct.setError(null);
  }, [pick, baseUrl, key, nativeModels, relay, outbound, accountTools]);
  const chosen = providers.find((p) => p.id === pick);
  const endpoint = chosen?.clients.find((c) => c.client === client)?.base_url;
  const urlChanged = !initial || pick !== original || (pick === CUSTOM && baseUrl.trim().replace(/\/+$/, '') !== initial.base_url);
  const keepKey = !urlChanged && initial?.key_set;
  const autoName = baseUrl.trim().match(/^https?:\/\/([a-z0-9.-]+)/i)?.[1].slice(0, 40) ?? '';
  const savedSource = !urlChanged && pick !== CUSTOM && !preset && !chosen;
  const connected = pick === CUSTOM ? baseUrl.trim() : preset || chosen || savedSource;
  const hasOverrides = initial?.model || Object.values(initial?.models ?? {}).some(Boolean);
  const missingCatalog = nativeModels && agent === 'codex' && catalog?.length === 0;
  const ready = ollama
    ? (accepted || agree) && local.new_enough && Boolean(localModel || local.models[0])
    : connected && (accepted || agree) && (keepKey || key.trim());
  const save = (e) => {
    e.preventDefault();
    if (!ready) return;
    run(async () => {
      if (ollama) {
        // Ollama 不认 Key（随便填），所有档位都用选的模型：Claude Code 的后台小任务默认用 haiku，本机没有
        const m = localModel || local.models[0];
        const r = await api.post(cfg.base, {
          kind: 'api',
          name: name.trim() || 'Ollama',
          base_url: local.base_url,
          api_key: 'ollama',
          models: Object.fromEntries(MODEL_KEYS.map((k) => [k, m])),
          accept: !accepted && agree,
        });
        onSaved(r);
        return;
      }
      const body = {
        kind: 'api',
        name: name.trim() || (pick === CUSTOM ? autoName : (initial ? preset?.name ?? chosen?.name : undefined)),
        api_key: key.trim() || undefined,
        accept: !accepted && agree,
        ...route,
        ...modelBody(),
      };
      if (urlChanged) Object.assign(body, source());
      const r = initial ? await api.put(`${cfg.base}/${initial.id}`, body) : await api.post(cfg.base, body);
      onSaved(r);
    });
  };
  // 地址从哪来（自己填的、快速配置、平台推荐的）
  const source = () => (savedSource ? { base_url: initial.base_url } : pick === CUSTOM ? { base_url: baseUrl.trim() } : preset ? { preset: preset.id } : { provider_id: pick });
  // 模型和 Key 的发法
  const modelBody = () => {
    const auth = preset?.auth ?? (xApiKey ? 'api_key' : 'bearer');
    if (nativeModels) return agent === 'codex' ? { native_models: true, model: '', models: {} } : { native_models: true, models: {}, auth };

    if (agent === 'codex') return { native_models: false, model: main.trim(), models: Object.fromEntries(Object.entries(codexMap).map(([k, v]) => [k, v.trim()]).filter(([, v]) => v)) };
    if (preset) return { native_models: false, models: { main: main.trim(), fable: main.trim(), opus: main.trim(), sonnet: main.trim(), haiku: fast.trim() }, auth };
    return { native_models: false, models, auth };
  };
  // 测试、获取模型列表：用表单里现在填的（还没保存也行），Key 没填时用保存的
  const draft = () => (ollama ? { base_url: local.base_url, api_key: 'ollama', models: Object.fromEntries(MODEL_KEYS.map((k) => [k, localModel || local.models[0]])) } : { id: initial?.id, api_key: key.trim() || undefined, ...route, ...modelBody(), ...source() });
  const canProbe = ollama ? Boolean(local.models[0]) : connected && (keepKey || key.trim());
  const runTest = async () => {
    if (!(await confirm({
      title: t('model.route_trial_title'),
      body: t('model.route_trial_body'),
      confirm: t('model.route_trial_confirm'),
    }))) return;
    setTestRes(null);
    testAct.run(async () => setTestRes(await api.post(`${cfg.base}/test`, draft())));
  };
  // 拿服务商的模型列表：给每一档下拉选；Claude 还没填的档位按名字猜一个（含 fable/opus/… 的）
  const fetchModels = () =>
    fetchAct.run(async () => {
      const r = await api.post(`${cfg.base}/provider-models`, draft());
      if (r.error || !r.models?.length) {
        setRemote([]);
        return;
      }
      setRemote(r.models);
      if (agent === 'claude' && !preset) {
        setModels((m) => Object.fromEntries(MODEL_KEYS.map((k) => [k, m[k] || (k === 'main' ? '' : guessModel(r.models, k))])));
      }
    });
  // 下拉里的：快速配置自带的（带价格）+ 服务商列出的
  const choices = [...(preset?.available ?? []), ...(remote ?? []).filter((id) => !preset?.available?.some((m) => m.id === id)).map((id) => ({ id }))];
  // “从服务商获取模型”按钮和结果说明
  const fetchRow = (
    <div className="cprof-fetch">
      <Button variant="ghost" icon={ListRestart} busy={fetchAct.busy} disabled={!canProbe} onClick={fetchModels}>
        {t('cprof.fetch_models')}
      </Button>
      {remote && <span className="small muted">{remote.length ? t('cprof.fetch_count', { n: remote.length }) : t('cprof.fetch_none')}</span>}
      <ErrorNote error={fetchAct.error} />
    </div>
  );
  return (
    <Modal open onClose={onClose} title={t(initial ? `${cfg.t}.edit_api` : `${cfg.t}.add_api`)} wide>
      <form onSubmit={save}>
        <Field label={t('model.provider')}>
          <Select value={pick} onChange={(e) => changeProvider(e.target.value)} disabled={fetchAct.busy || testAct.busy}>
            <option value={CUSTOM}>{t('model.custom')}</option>
            {savedSource && <option value={pick}>{initial.name}</option>}
            {providers.map((p) => (
              <option key={p.id} value={p.id}>
                <span className="model-option-head"><ProviderLogo p={p} />{p.name} <span className="badge">{t('promotion.label')}</span></span>
              </option>
            ))}
            {presets.map((p) => <option key={p.id} value={PRESET + p.id}>{p.name}</option>)}
            {local && <option value={OLLAMA}>{t('cprof.ollama')}</option>}
          </Select>
        </Field>
        {pick === CUSTOM && (
          <Field label={t('model.custom_url')} hint={t(`model.custom_url_hint_${agent}`)}>
            <input value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} placeholder={agent === 'codex' ? 'https://api.example.com/v1' : 'https://api.example.com'} inputMode="url" spellCheck={false} autoCapitalize="none" required />
          </Field>
        )}
        {savedSource && <p className="small mono muted">{initial.base_url}</p>}
        {chosen && (
          <div className="model-detail">
            {chosen.tagline && <b>{chosen.tagline}</b>}
            {chosen.description && <p className="small" style={{ whiteSpace: 'pre-wrap' }}>{chosen.description}</p>}
            <p className="small muted" style={{ margin: 0 }}>
              {t('model.endpoint')} <span className="mono">{endpoint}</span> ·{' '}
              <a href={chosen.homepage_url} target="_blank" rel="noopener noreferrer sponsored">
                {t('model.homepage')}
              </a>
            </p>
          </div>
        )}
        {preset && (
          <div className="model-detail">
            <p className="small muted" style={{ margin: 0 }}>
              {t('model.endpoint')} <span className="mono">{preset.base_url}</span> ·{' '}
              <a href={preset.key_url} target="_blank" rel="noopener noreferrer">
                {t('cprof.preset_key')} <ExternalLink size={13} style={{ verticalAlign: '-2px' }} />
              </a>
            </p>
          </div>
        )}
        {ollama && (
          <div className="model-detail">
            <p className="small" style={{ margin: 0 }}>
              {t('cprof.ollama_intro')} <span className="mono">{local.base_url}</span>
            </p>
            {!local.new_enough && <Note kind="warn">{t('cprof.ollama_old', { version: local.version })}</Note>}
            {local.models.length === 0 && <Note kind="warn">{t('cprof.ollama_no_models')}</Note>}
          </div>
        )}
        {ollama && local.models.length > 0 && (
          <Field label={t('cprof.ollama_model')} hint={t('cprof.ollama_model_hint')}>
            <Select value={localModel || local.models[0]} onChange={(e) => setLocalModel(e.target.value)}>
              {local.models.map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
            </Select>
          </Field>
        )}
        {!ollama && (
          <Field label="API Key" hint={keepKey ? t('model.key_keep') : t('model.key_hint')}>
            <PasswordInput
              value={key}
              onChange={(e) => {
                setKey(e.target.value);
                if (e.target.value.trim().startsWith('sk-ant-api')) setXApiKey(true);
              }}
              autoComplete="off"
              spellCheck={false}
              placeholder={keepKey ? '••••••••' : 'sk-…'}
              autoFocus={Boolean(preset) && !initial}
            />
          </Field>
        )}
        {!ollama && (
          <>
            <Field label={t('cprof.name')} hint={pick === CUSTOM ? t('model.auto_name') : t('cprof.name_hint_provider')}>
              <input value={name} onChange={(e) => setName(e.target.value)} maxLength={40} placeholder={pick === CUSTOM ? autoName : preset?.name ?? chosen?.name ?? ''} />
            </Field>
            <Field label={t('model.catalog')} hint={nativeModels ? t(`${cfg.t}.api_intro`) : undefined}>
              <Select value={nativeModels ? 'native' : 'provider'} onChange={(e) => setNative(e.target.value === 'native')}>
                <option value="native">{t('model.native')}</option>
                <option value="provider">{t('model.provider_models')}</option>
              </Select>
            </Field>
          </>
        )}
        {!ollama && canRoute && (
          <>
            <CheckRow checked={relay} onChange={setRelay} label={t('model.local_proxy')} hint={t('model.local_proxy_hint')} />
            {relay && (
              <Field label={t('model.outbound_proxy')} hint={t('model.outbound_hint')}>
                <input type="url" value={outbound} onChange={e => setOutbound(e.target.value)} placeholder="http://127.0.0.1:7890" autoComplete="off" spellCheck={false} maxLength={512} />
              </Field>
            )}
            {agent === 'claude' && <CheckRow checked={accountTools} onChange={setAccountTools} label={t('model.account_tools')} hint={t('model.account_tools_hint')} />}
          </>
        )}
        {nativeModels && hasOverrides && <Note kind="warn">{t('model.clear_overrides')}</Note>}
        {!ollama && !nativeModels && (preset || agent === 'codex') && (
          <div className="cprof-models">
            <Field label={t(agent === 'codex' ? 'cprof.model_codex' : 'cprof.model_main')} hint={agent === 'codex' ? t('model.model_hint') : undefined}>
              <ModelInput id="ll-model-main" value={main} onChange={setMain} available={choices} placeholder={t('cprof.model_default')} />
            </Field>
            {agent === 'claude' && (
              <Field label={t('cprof.model_fast')} hint={t('cprof.model_fast_hint')}>
                <ModelInput id="ll-model-fast" value={fast} onChange={setFast} available={choices} placeholder={t('cprof.model_default')} />
              </Field>
            )}
          </div>
        )}
        {agent === 'claude' && !ollama && !preset && (
          <FoldNote summary={t('model.auth_options')} open={xApiKey}>
            <label className="check-row">
              <input type="checkbox" checked={xApiKey} onChange={(e) => setXApiKey(e.target.checked)} />
              <span>
                {t('cprof.auth_api_key')}
                <span className="small muted" style={{ display: 'block' }}>
                  {t('cprof.auth_api_key_hint')}
                </span>
              </span>
            </label>
          </FoldNote>
        )}
        {agent === 'claude' && !ollama && !preset && !nativeModels && (
          <FoldNote summary={t('cprof.models')} open={Boolean(remote) || MODEL_KEYS.some((k) => initial?.models?.[k])}>
            <p className="small muted" style={{ marginTop: 0 }}>
              {t('cprof.models_hint')}
            </p>
            {fetchRow}
            <div className="cprof-models">
              {MODEL_KEYS.map((k) => (
                <Field
                  key={k}
                  label={
                    <>
                      {t(`cprof.model.${k}`)}
                      <span className="cprof-env mono">{MODEL_ENV[k]}</span>
                    </>
                  }
                >
                  <ModelInput id={`ll-model-${k}`} value={models[k]} onChange={(v) => setModels((m) => ({ ...m, [k]: v }))} available={choices} />
                </Field>
              ))}
            </div>
          </FoldNote>
        )}
        {agent === 'codex' && !nativeModels && (
          <FoldNote summary={t('xprof.map')} open={Boolean(remote) || Object.keys(initial?.models ?? {}).length > 0}>
            <p className="small muted" style={{ marginTop: 0 }}>
              {t('xprof.map_hint')}
            </p>
            {fetchRow}
            {!catalog && <Skeleton height={40} />}
            {catalog?.length === 0 && <p className="small muted">{t('xprof.map_no_catalog')}</p>}
            <div className="cprof-models">
              {[...(catalog ?? []).filter((m) => m.section !== 'more' || codexMap[m.value]), ...Object.keys(codexMap).filter((k) => !catalog?.some((m) => m.value === k)).map((k) => ({ value: k, label: k }))].map((m) => (
                <Field
                  key={m.value}
                  label={
                    <>
                      {m.label}
                      {m.label !== m.value && <span className="cprof-env mono">{m.value}</span>}
                    </>
                  }
                >
                  <ModelInput id={`ll-xmap-${m.value}`} value={codexMap[m.value] ?? ''} onChange={(v) => setCodexMap((c) => ({ ...c, [m.value]: v }))} available={choices} placeholder={t('xprof.map_ph')} />
                </Field>
              ))}
            </div>
          </FoldNote>
        )}
        <div className="cprof-test-row">
          <Button variant="ghost" icon={Zap} busy={testAct.busy} disabled={!canProbe || missingCatalog} onClick={runTest}>
            {t('cprof.test')}
          </Button>
          <span className="small muted">{testAct.busy ? <TestProgress /> : missingCatalog ? t('model.no_catalog') : t(agent === 'claude' ? 'cprof.test_hint' : nativeModels ? 'model.native_test' : 'xprof.test_hint')}</span>
        </div>
        <ErrorNote error={testAct.error} />
        {testRes && <TestResults agent={agent} data={testRes} catalog={catalog} />}
        <FoldNote kind="warn" summary={t('model.disclaimer.title')}>
          <Disclaimer />
        </FoldNote>
        {!accepted && (
          <label className="check-row">
            <input type="checkbox" checked={agree} onChange={(e) => setAgree(e.target.checked)} />
            <span>{t('model.disclaimer.agree')}</span>
          </label>
        )}
        <ErrorNote error={error} />
        <div className="modal-actions">
          <Button variant="ghost" onClick={onClose}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" busy={busy} disabled={!ready}>
            {t('action.save')}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

// ---------------- 模型设置（src/model_tuning.rs） ----------------
// 上下文窗口、自动压缩等常用项，按两个助手各自支持的开关来：Claude Code 是启动时的环境变量，Codex 是 config.toml 的键（-c / 会话的 config）。
// 都不填就照它们自己的默认；新建、重新启动的会话生效。

const CODEX_EFFORTS = ['minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra'];
const CODEX_SUMMARIES = ['auto', 'concise', 'detailed', 'none'];
const CODEX_VERBOSITY = ['low', 'medium', 'high'];

/** “400k”“1m”“128000”→ token 数；空的是 null，看不懂的是 NaN */
export function parseTokens(v) {
  const s = String(v ?? '').trim().toLowerCase().replace(/[,_\s]/g, '');
  if (!s) return null;
  const m = /^(\d+(?:\.\d+)?)([km]?)$/.exec(s);
  if (!m) return NaN;
  return Math.round(Number(m[1]) * (m[2] === 'm' ? 1_000_000 : m[2] === 'k' ? 1_000 : 1));
}

/** 400000 → “400K”，1000000 → “1M” */
export function tokensText(n) {
  if (n == null) return '';
  if (n >= 1_000_000 && n % 100_000 === 0) return `${n / 1_000_000}M`;
  if (n >= 1_000 && n % 1_000 === 0) return `${n / 1_000}K`;
  return String(n);
}

/** Antigravity 的自动压缩点 → “800K”“80%” */
function agyCompactText(x) {
  return x?.compact_tokens ? tokensText(x.compact_tokens) : x?.compact_pct ? `${x.compact_pct}%` : '';
}

/** “800K”“80%”→ { compact_tokens } / { compact_pct }；空的是 {}，看不懂的是 null */
export function parseAgyCompact(v) {
  const s = String(v ?? '').trim();
  if (!s) return {};
  const pm = /^(\d+(?:\.\d+)?)\s*%$/.exec(s);
  if (pm) {
    const p = Math.round(Number(pm[1]));
    return p >= 20 && p <= 95 ? { compact_pct: p } : null;
  }
  const n = parseTokens(s);
  return Number.isNaN(n) || n < 100_000 || n > 10_000_000 ? null : { compact_tokens: n };
}

/** Antigravity：只有自动压缩点（AGY_CLI_AUTO_COMPACT_OVERRIDE，起 agy acp 时带上） */
function AgyTuningModal({ p, onClose, onSaved }) {
  const api = useApi();
  const { t } = useTranslation();
  const [v, setV] = useState(() => agyCompactText(p.tuning));
  const { busy, error, run } = useAction();
  const [cur] = useLoad(() => api.get(`/agy-profiles/${p.id}/tuning/current`).catch(() => null), [p.id]);
  const parsed = parseAgyCompact(v);
  const save = (e) => {
    e.preventDefault();
    if (parsed) run(async () => onSaved(await api.put(`/agy-profiles/${p.id}/tuning`, parsed)));
  };
  const reset = () => run(async () => onSaved(await api.put(`/agy-profiles/${p.id}/tuning`, {})));
  const hint = parsed?.compact_tokens ? `= ${parsed.compact_tokens.toLocaleString()} tokens · ${t('tune.agy_compact_hint')}` : t('tune.agy_compact_hint');
  const curValid = cur?.compact_tokens != null || cur?.compact_pct != null;
  return (
    <Modal open onClose={onClose} title={t('tune.title', { name: profileName(t, p, 'agy') })} wide>
      <form onSubmit={save}>
        <p className="small muted" style={{ marginTop: 0 }}>
          {t('tune.intro_agy')}
        </p>
        {cur?.raw && (
          <Note kind={curValid ? 'info' : 'warn'}>
            <b>{t(curValid ? 'tune.agy_cur' : 'tune.agy_cur_invalid', { v: cur.raw })}</b>
          </Note>
        )}
        <h3 className="tune-head">{t('tune.sec_context')}</h3>
        <div className="cprof-models">
          <Field label={t('tune.compact_limit')} hint={hint} error={parsed ? null : t('tune.agy_compact_range')}>
            <input className="mono" value={v} onChange={(e) => setV(e.target.value)} inputMode="text" spellCheck={false} autoCapitalize="none" placeholder={cur?.raw && curValid ? t('tune.from_file', { v: cur.raw }) : t('tune.default')} maxLength={12} />
          </Field>
        </div>
        <p className="small muted">{t('tune.agy_window')}</p>
        <p className="small muted">{t('tune.agy_applies')}</p>
        <ErrorNote error={error} />
        <div className="modal-actions">
          <Button variant="ghost" onClick={reset} disabled={busy}>
            {t('tune.reset')}
          </Button>
          <Button variant="ghost" onClick={onClose}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" busy={busy} disabled={!parsed}>
            {t('action.save')}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

/** 列表里那一行底下的摘要：设了哪些 */
function tuningSummary(t, agent, p) {
  const x = p.tuning;
  if (!x) return [];
  if (agent === 'agy') return x.compact_tokens || x.compact_pct ? [t('tune.sum_compact', { n: agyCompactText(x) })] : [];
  const api = p.kind === 'api';
  const out = [];
  if (x.context_window && (api || agent === 'codex')) out.push(t('tune.sum_window', { n: tokensText(x.context_window) }));
  if (x.no_1m) out.push(t('tune.sum_no_1m'));
  if (x.no_auto_compact) out.push(t('tune.sum_no_compact'));
  else if (x.compact_window || x.compact_limit) out.push(t('tune.sum_compact', { n: tokensText(x.compact_window ?? x.compact_limit) }));
  if (x.max_output) out.push(t('tune.sum_output', { n: tokensText(x.max_output) }));
  if (x.effort) out.push(t('tune.sum_effort', { v: x.effort }));
  return out;
}

function TokenField({ label, hint, value, onChange, placeholder, min, max }) {
  const { t } = useTranslation();
  const n = parseTokens(value);
  const bad = Number.isNaN(n) || (n != null && (n < min || n > max));
  return (
    <Field label={label} hint={n && !bad ? `= ${n.toLocaleString()} tokens${hint ? ` · ${hint}` : ''}` : hint} error={bad ? t('tune.range', { min: tokensText(min), max: tokensText(max) }) : null}>
      <input className="mono" value={value} onChange={(e) => onChange(e.target.value)} inputMode="text" spellCheck={false} autoCapitalize="none" placeholder={placeholder ?? t('tune.default')} maxLength={12} />
    </Field>
  );
}

function CheckRow({ checked, onChange, label, hint, disabled }) {
  return (
    <label className="check-row">
      <input type="checkbox" checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
      <span>
        {label}
        {hint && (
          <span className="small muted" style={{ display: 'block' }}>
            {hint}
          </span>
        )}
      </span>
    </label>
  );
}

/** claude-opus-5-5 → Opus 5.5（只为显示） */
function modelShort(id) {
  const m = /^claude-([a-z]+)-(\d+)(?:-(\d+))?/.exec(String(id ?? ''));
  return m ? `${m[1][0].toUpperCase()}${m[1].slice(1)} ${m[2]}${m[3] ? `.${m[3]}` : ''}` : String(id ?? '');
}

/** 用户自己的配置文件里（settings.json / config.toml）已经设了的：不填时照的就是这些，列出来别让人以为是空的 */
function userTuningLines(t, agent, cur) {
  if (!cur) return [];
  const out = [];
  if (agent === 'codex') {
    if (cur.context_window) out.push(t('tune.cur_window', { n: tokensText(cur.context_window) }));
    if (cur.compact_limit) out.push(t('tune.cur_compact', { n: tokensText(cur.compact_limit) }));
    if (cur.effort) out.push(t('tune.sum_effort', { v: cur.effort }));
    if (cur.summary) out.push(`model_reasoning_summary = ${cur.summary}`);
    if (cur.verbosity) out.push(`model_verbosity = ${cur.verbosity}`);
    return out;
  }
  const c = cur.compact ?? {};
  if (c.enabled === false) out.push(t('tune.cur_compact_off'));
  else {
    for (const m of cur.compact_models ?? []) out.push(m.at ? t('tune.cur_compact_model', { model: modelShort(m.model), n: tokensText(m.at) }) : t('tune.cur_compact_model_auto', { model: modelShort(m.model) }));
    if (c.at && c.source !== 'env') out.push(t('tune.cur_compact', { n: tokensText(c.at) }));
  }
  out.push(c.idle ? t('tune.cur_idle_on', { n: tokensText(c.idle_min) }) : t('tune.cur_idle_off'));
  if (cur.no_1m) out.push(t('tune.sum_no_1m'));
  if (cur.context_window) out.push(t('tune.cur_window', { n: tokensText(cur.context_window) }));
  if (cur.max_output) out.push(t('tune.sum_output', { n: tokensText(cur.max_output) }));
  return out;
}

function TuningModal({ agent, p, onClose, onSaved }) {
  const api = useApi();
  const { t } = useTranslation();
  const cfg = AGENTS[agent];
  // 第三方接口（不能叫 api：会盖住上面引入的 api，保存、读配置时报 api.put is not a function）
  const isApi = p.kind === 'api';
  const x = p.tuning ?? {};
  const tok = (n) => (n ? tokensText(n) : '');
  const [f, setF] = useState(() => ({
    context_window: tok(x.context_window),
    compact: tok(agent === 'codex' ? x.compact_limit : x.compact_window),
    max_output: tok(x.max_output),
    no_1m: Boolean(x.no_1m),
    no_auto_compact: Boolean(x.no_auto_compact),
    always_effort: Boolean(x.always_effort),
    timeout: String((agent === 'codex' ? x.idle_timeout_secs : x.timeout_secs) ?? ''),
    effort: x.effort ?? '',
    summary: x.summary ?? '',
    verbosity: x.verbosity ?? '',
  }));
  const set = (k) => (v) => setF((o) => ({ ...o, [k]: v }));
  const { busy, error, run } = useAction();
  // 用户自己的配置文件里设了什么（读不到就当没有）
  const [cur] = useLoad(() => api.get(`${cfg.base}/${p.id}/tuning/current`).catch(() => null), [agent, p.id]);
  const curLines = userTuningLines(t, agent, cur);
  const curFile =
    agent === 'codex'
      ? cur?.source ?? '~/.codex/config.toml'
      : (cur?.compact?.source !== 'env' && cur?.compact?.source) || cur?.compact_models?.[0]?.source || '~/.claude/settings.json';
  // 不填时输入框里灰字写配置文件里的值
  const fromFile = (n) => (n ? t('tune.from_file', { v: tokensText(n) }) : undefined);
  const perModel = agent === 'claude' && (cur?.compact_models ?? []).some((m) => m.at);
  const win = parseTokens(f.context_window);
  const compact = parseTokens(f.compact);
  const out = parseTokens(f.max_output);
  const timeout = f.timeout.trim() ? Number(f.timeout) : null;
  const inRange = (n, a, b) => n == null || (!Number.isNaN(n) && n >= a && n <= b);
  const timeoutOk = timeout == null || (Number.isInteger(timeout) && timeout >= 10 && timeout <= 3600);
  const codexOrder = agent !== 'codex' || win == null || compact == null || compact < win;
  const ok =
    inRange(win, 8_000, 10_000_000) &&
    (agent === 'codex' ? inRange(compact, 1_000, 10_000_000) : inRange(compact, 100_000, 1_000_000)) &&
    inRange(out, 1_000, 1_000_000) &&
    timeoutOk &&
    codexOrder;
  const body = () =>
    agent === 'codex'
      ? {
          context_window: win,
          compact_limit: compact,
          effort: f.effort || null,
          summary: f.summary || null,
          verbosity: f.verbosity || null,
          idle_timeout_secs: isApi ? timeout : null,
        }
      : {
          context_window: isApi ? win : null,
          no_1m: f.no_1m,
          no_auto_compact: f.no_auto_compact,
          compact_window: compact,
          max_output: out,
          always_effort: isApi && f.always_effort,
          timeout_secs: isApi ? timeout : null,
        };
  const save = (e) => {
    e.preventDefault();
    run(async () => onSaved(await api.put(`${cfg.base}/${p.id}/tuning`, body())));
  };
  const reset = () => run(async () => onSaved(await api.put(`${cfg.base}/${p.id}/tuning`, {})));
  const choose = (k, list, prefix) => (
    <Select value={f[k]} onChange={(e) => set(k)(e.target.value)}>
      <option value="">{cur?.[k] ? t('tune.default_file', { v: t(`${prefix}.${cur[k]}`, { defaultValue: cur[k] }) }) : t('tune.default')}</option>
      {list.map((v) => (
        <option key={v} value={v}>
          {t(`${prefix}.${v}`, { defaultValue: v })}
        </option>
      ))}
    </Select>
  );
  return (
    <Modal open onClose={onClose} title={t('tune.title', { name: profileName(t, p, agent) })} wide>
      <form onSubmit={save}>
        <p className="small muted" style={{ marginTop: 0 }}>
          {t(`tune.intro_${agent}`)}
        </p>
        {curLines.length > 0 && (
          <Note>
            <b>{t('tune.cur_title', { file: curFile })}</b>
            <ul className="tune-cur">
              {curLines.map((l) => (
                <li key={l}>{l}</li>
              ))}
            </ul>
          </Note>
        )}
        <h3 className="tune-head">{t('tune.sec_context')}</h3>
        <div className="cprof-models">
          {(isApi || agent === 'codex') && (
            <TokenField label={t('tune.context_window')} hint={t(`tune.context_window_hint_${agent}`)} value={f.context_window} onChange={set('context_window')} min={8_000} max={10_000_000} placeholder={fromFile(cur?.context_window)} />
          )}
          {agent === 'claude' ? (
            <TokenField
              label={t('tune.compact_window')}
              hint={t('tune.compact_window_hint')}
              value={f.no_auto_compact ? '' : f.compact}
              onChange={set('compact')}
              min={100_000}
              max={1_000_000}
              placeholder={f.no_auto_compact ? t('tune.compact_off') : perModel ? t('tune.from_file_models') : fromFile(cur?.compact?.source !== 'env' ? cur?.compact?.at : null)}
            />
          ) : (
            <TokenField label={t('tune.compact_limit')} hint={t('tune.compact_limit_hint')} value={f.compact} onChange={set('compact')} min={1_000} max={10_000_000} placeholder={fromFile(cur?.compact_limit)} />
          )}
        </div>
        {!codexOrder && <Note kind="warn">{t('tune.compact_over')}</Note>}
        {perModel && compact != null && !Number.isNaN(compact) && !f.no_auto_compact && <Note kind="warn">{t('tune.compact_overrides_models')}</Note>}
        {agent === 'claude' && (
          <>
            <CheckRow checked={f.no_auto_compact} onChange={set('no_auto_compact')} label={t('tune.no_auto_compact')} hint={t('tune.no_auto_compact_hint')} />
            <CheckRow checked={f.no_1m} onChange={set('no_1m')} label={t('tune.no_1m')} hint={t('tune.no_1m_hint')} />
          </>
        )}
        <h3 className="tune-head">{t('tune.sec_output')}</h3>
        {agent === 'claude' ? (
          <>
            <div className="cprof-models">
              <TokenField label={t('tune.max_output')} hint={t('tune.max_output_hint')} value={f.max_output} onChange={set('max_output')} min={1_000} max={1_000_000} />
            </div>
            {isApi && <CheckRow checked={f.always_effort} onChange={set('always_effort')} label={t('tune.always_effort')} hint={t('tune.always_effort_hint')} />}
            {!isApi && <p className="small muted">{t('tune.effort_claude')}</p>}
          </>
        ) : (
          <div className="cprof-models">
            <Field label={t('tune.effort')} hint={t('tune.effort_hint')}>
              {choose('effort', CODEX_EFFORTS, 'tune.effort_v')}
            </Field>
            <Field label={t('tune.summary')} hint={t('tune.summary_hint')}>
              {choose('summary', CODEX_SUMMARIES, 'tune.summary_v')}
            </Field>
            <Field label={t('tune.verbosity')} hint={t('tune.verbosity_hint')}>
              {choose('verbosity', CODEX_VERBOSITY, 'tune.verbosity_v')}
            </Field>
          </div>
        )}
        {isApi && (
          <>
            <h3 className="tune-head">{t('tune.sec_network')}</h3>
            <div className="cprof-models">
              <Field label={t(`tune.timeout_${agent}`)} hint={t(`tune.timeout_${agent}_hint`)} error={timeoutOk ? null : t('tune.timeout_range')}>
                <input className="mono" value={f.timeout} onChange={(e) => set('timeout')(e.target.value.replace(/\D/g, ''))} inputMode="numeric" placeholder={t('tune.default')} maxLength={4} />
              </Field>
            </div>
          </>
        )}
        <p className="small muted">{t('tune.applies')}</p>
        <ErrorNote error={error} />
        <div className="modal-actions">
          <Button variant="ghost" onClick={reset} disabled={busy}>
            {t('tune.reset')}
          </Button>
          <Button variant="ghost" onClick={onClose}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" busy={busy} disabled={!ok}>
            {t('action.save')}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

const PROFILES_STORAGE_PREFIX = 'looklook.cache.profiles:';
const profilesMem = new Map();
const profileStatusMem = new Map();

function apiDeviceKey(api) {
  const dev = api === baseApi || api?.device === undefined ? selectedDevice() : api.device;
  return !dev || isLocalDevice(dev) ? 'local' : dev;
}

function readProfilesCache(key) {
  if (profilesMem.has(key)) return profilesMem.get(key);
  try {
    const raw = sessionStorage.getItem(PROFILES_STORAGE_PREFIX + key);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    if (parsed && Array.isArray(parsed.profiles)) {
      profilesMem.set(key, parsed);
      return parsed;
    }
  } catch {
    /* 忽略不可用的 sessionStorage */
  }
  return null;
}

function writeProfilesCache(key, value) {
  if (!value || !Array.isArray(value.profiles)) return;
  profilesMem.set(key, value);
  try {
    sessionStorage.setItem(PROFILES_STORAGE_PREFIX + key, JSON.stringify(value));
  } catch {
    /* 存不了就只放内存 */
  }
}

/**
 * 一个配置。Claude Code 的官方账号：已登录时按钮是“查用量”（请 Claude Code 去取，顺便确认登录状态；登录失效就提示重新登录），
 * 没登录时是“登录”，“重新登录”在更多菜单里。
 */
/** Official Codex quota is fetched on demand for exactly this device/profile. */
function CodexQuotaLine({ api, profileId, disabled }) {
  const { t } = useTranslation();
  const device = usageDeviceKey(apiDeviceKey(api));
  const [result, setResult] = useState(() => readProfileUsage(device, 'codex', profileId));
  const action = useAction();
  const pending = useRef(false);
  useEffect(() => {
    setResult(readProfileUsage(device, 'codex', profileId));
    return subscribeUsage((detail) => {
      if (detail.device === device && detail.agent === 'codex' && detail.profileId === profileId) {
        setResult(readProfileUsage(device, 'codex', profileId));
      }
    });
  }, [device, profileId]);
  useEffect(() => {
    let alive = true;
    api.post(`/codex-profiles/${encodeURIComponent(profileId)}/usage`, {}).then((r) => {
      if (!alive) return;
      if (r?.state === 'ok') {
        const next = { ...r, at: r.at ?? Date.now() };
        writeProfileUsage(device, 'codex', profileId, next);
        setResult(readProfileUsage(device, 'codex', profileId) ?? next);
      } else if (r?.state === 'no_limits' && readProfileUsage(device, 'codex', profileId)?.state === 'logged_out') {
        clearProfileUsage(device, 'codex', profileId);
        setResult(null);
      }
    }).catch(() => {});
    return () => { alive = false; };
  }, [api, device, profileId]);
  const query = async () => {
    if (disabled || pending.current) return;
    pending.current = true;
    try {
      const r = await action.run(() => api.post(`/codex-profiles/${encodeURIComponent(profileId)}/usage?refresh=1`, {}));
      const next = ['ok', 'api_key', 'no_limits', 'logged_out'].includes(r?.state)
        ? { ...r, at: r.at ?? Date.now() }
        : { state: 'failed', at: Date.now() };
      if (next.state === 'ok' || next.state === 'logged_out') {
        writeProfileUsage(device, 'codex', profileId, next);
        setResult(readProfileUsage(device, 'codex', profileId));
        window.dispatchEvent(new Event('ll-profiles-changed'));
        return;
      }
      setResult((prev) => next.state === 'failed' && prev?.state === 'ok'
        ? { ...prev, stale: true }
        : next);
    } finally {
      pending.current = false;
    }
  };
  const label = (w) => {
    const mins = w.minutes;
    if (!mins) return t(w.role === 'primary' ? 'xprof.quota_primary' : 'xprof.quota_secondary');
    if (mins % 1440 === 0) return t('xprof.quota_days', { count: mins / 1440 });
    if (mins % 60 === 0) return t('xprof.quota_hours', { count: mins / 60 });
    return t('xprof.quota_minutes', { count: mins });
  };
  const windows = result?.limits?.windows ?? [];
  const note = action.error || result?.stale ? 'xprof.quota_stale' :
    result?.state === 'api_key' ? 'xprof.quota_api_key' :
    result?.state === 'no_limits' ? 'cprof.usage_empty' :
    result?.state === 'logged_out' ? 'xprof.logged_out' :
    result?.state === 'failed' ? 'cprof.usage_failed' : '';
  return (
    <span className="cprof-quota">
      <Button variant="ghost" className="btn-sm" icon={Gauge} onClick={query} busy={action.busy} disabled={disabled}>
        {t(result ? 'xprof.quota_refresh' : 'xprof.quota_view')}
      </Button>
      <span role="status" aria-live="polite" aria-busy={action.busy} className="small cprof-quota-content">
        {note && <span className="muted">{t(windows.length ? note : note === 'xprof.quota_stale' ? 'cprof.usage_failed' : note)}</span>}
        {windows.map((w) => {
          const used = Math.round(Math.min(100, Math.max(0, w.used)));
          const name = [w.bucket, label(w)].filter(Boolean).join(' · ');
          return (
            <span key={w.id} className="cprof-quota-window">
              <span>{name}</span>
              <span className={used >= 85 ? 'cprof-warn' : 'muted'}>{t('xprof.quota_used', { used })}</span>
              <progress max={100} value={used} aria-label={name} />
              <span className="muted">{w.resets_at ? t('cprof.usage_reset', { at: formatTime(w.resets_at) }) : t('cprof.usage_reset_unknown')}</span>
            </span>
          );
        })}
        {windows.length > 0 && result.at && <span className="muted">{t('xprof.quota_checked_at', { at: new Date(result.at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) })}</span>}
      </span>
    </span>
  );
}

function ProfileRow({ agent, p, isDefault, busy, nonce, quotaRevision, onTeam, onDefault, onLogin, onLogout, onEdit, onTune, onRemove, only }) {
  const api = useApi();
  const { t } = useTranslation();
  const toast = useToast();
  const cfg = AGENTS[agent];
  const official = p.kind === 'official' || agent === 'agy';
  const hasLogin = official && (agent === 'claude' || agent === 'agy' || agent === 'codex');
  const hasOfficialUsage = official && (agent === 'claude' || agent === 'agy');
  const hasStatus = official && (agent === 'claude' || agent === 'agy' || agent === 'codex');
  const statusKey = `${apiDeviceKey(api)}:${agent}:${p.id}`;
  const device = usageDeviceKey(apiDeviceKey(api));
  const [loaded, err] = useLoad(() => (hasStatus ? api.get(`${cfg.base}/${p.id}/status`) : Promise.resolve(null)), [agent, p.id, nonce]);
  useEffect(() => {
    if (loaded && !loaded.error) profileStatusMem.set(statusKey, loaded);
  }, [loaded, statusKey]);
  // 查用量时顺便拿到的登录状态比上面问到的新；重新问过之后以问到的为准；切换页签时先用上次缓存不闪“正在检查”
  const [fresh, setFresh] = useState(null);
  useEffect(() => setFresh(null), [loaded]);
  const s = fresh ?? loaded ?? (hasStatus ? profileStatusMem.get(statusKey) ?? null : null);
  const [usage, setUsage] = useState(() => readProfileUsage(device, agent, p.id));
  const q = useAction();
  const check = useAction();
  const probe = async () => {
    const result = await check.run(() => api.post(`/model-routes/${agent}/${encodeURIComponent(p.id)}/probe`, {}));
    if (result) {
      window.dispatchEvent(new Event('ll-profiles-changed'));
      toast(t(result.reached ? 'model.route_probe_ok' : 'model.route_probe_failed'), result.reached ? 'ok' : 'error');
    }
  };
  useEffect(() => {
    if (check.error) toast(errorText(t, check.error), 'error');
  }, [check.error]);
  useEffect(() => {
    setUsage(readProfileUsage(device, agent, p.id));
    return subscribeUsage((detail) => {
      if (detail.device === device && detail.agent === agent && detail.profileId === p.id) {
        setUsage(readProfileUsage(device, agent, p.id));
      }
    });
  }, [device, agent, p.id]);
  const canPassiveUsage = (hasOfficialUsage && (Boolean(s?.logged_in) || !s)) || (!official && p.quota && p.key_set);
  useEffect(() => {
    if (!canPassiveUsage) return undefined;
    let alive = true;
    api.post(`${cfg.base}/${p.id}/usage`, {}).then((r) => {
      if (!alive) return;
      if (r?.state === 'ok') {
        const next = { ...r, at: r.at ?? Date.now() };
        writeProfileUsage(device, agent, p.id, next);
        setUsage(readProfileUsage(device, agent, p.id) ?? next);
      } else if (r?.state === 'no_limits' && readProfileUsage(device, agent, p.id)?.state === 'logged_out') {
        clearProfileUsage(device, agent, p.id);
        setUsage(null);
      }
    }).catch(() => {});
    return () => { alive = false; };
  }, [api, cfg.base, device, agent, p.id, canPassiveUsage]);
  // 登录状态比列表缓存更新，切换账号或退出后及时更新默认名称。
  if (p.id === 'official' && s && !s.error) p = { ...p, email: s.logged_in ? s.email : null };
  const name = profileName(t, p, agent);
  const take = (r) => {
    if (r.status && !r.status.error) {
      profileStatusMem.set(statusKey, r.status);
      setFresh(r.status);
    }
    if (r.state === 'ok' || r.state === 'logged_out') {
      const next = r.state === 'ok' ? { ...r, at: r.at ?? Date.now() } : { state: 'logged_out', at: r.at ?? Date.now() };
      writeProfileUsage(device, agent, p.id, next);
      setUsage(readProfileUsage(device, agent, p.id) ?? next);
      window.dispatchEvent(new Event('ll-profiles-changed'));
    } else if (r.state === 'failed') {
      setUsage((prev) => (prev?.state === 'ok' ? { ...prev, stale: true } : prev));
    }
  };
  const queryUsage = async () => {
    const r = await q.run(() => api.post(`${cfg.base}/${p.id}/usage?refresh=1`, {}));
    if (!r) return;
    take(r);
    if (r.state === 'logged_out') toast(t('cprof.expired_toast', { name }), 'error');
    else if (r.state === 'no_limits') toast(t(agent === 'agy' ? 'aprof.usage_none' : official ? 'cprof.usage_none' : 'cprof.usage_none_api'), 'error');
    else if (r.state === 'failed') toast(t('cprof.usage_failed'), 'error');
  };
  useEffect(() => {
    if (q.error) toast(errorText(t, q.error), 'error');
  }, [q.error]);
  const loggedIn = Boolean(s?.logged_in);
  const model = agent === 'codex' ? p.model : p.models?.main;
  const tuned = tuningSummary(t, agent, p);
  return (
    <li className={isDefault ? 'cprof-default' : ''}>
      <button
        type="button"
        className="cprof-radio"
        role="radio"
        aria-checked={isDefault}
        disabled={busy}
        onClick={() => !isDefault && onDefault(p)}
        title={isDefault ? t('cprof.is_default') : t('cprof.make_default')}
        aria-label={`${name} · ${isDefault ? t('cprof.is_default') : t('cprof.make_default')}`}
      />
      <span className="grow" style={{ minWidth: 0 }}>
        <b className="cprof-name">
          <KindIcon p={p} />
          <span className="ellipsis">{name}</span>
          {p.proxy?.enabled && <span className="badge">{t('model.local_proxy')}</span>}
          {p.team_enabled && <span className="badge">{t('cprof.team')}</span>}
          {isDefault && <span className="badge badge-ok">{t('cprof.default')}</span>}
        </b>
        <span className="small" style={{ display: 'block' }}>
          {hasStatus ? (
            <LoginStatus name={name} s={s} err={err} expired={usage?.state === 'logged_out'} agent={agent} />
          ) : official ? (
            <span className="muted">{t('xprof.builtin_desc')}</span>
          ) : (
            <>
              <span className="mono muted ellipsis">{p.base_url}</span>
              {model && <span className="muted"> · {model}</span>}
              {!p.key_set && (
                <span className="cprof-warn">
                  {' '}
                  · <KeyRound size={13} style={{ verticalAlign: '-2px' }} /> {t('cprof.no_key')}
                </span>
              )}
            </>
          )}
        </span>
        {tuned.length > 0 && (
          <button type="button" className="small muted cprof-tuned" onClick={() => onTune(p)} title={t('tune.menu')}>
            <SlidersHorizontal size={13} aria-hidden="true" /> {tuned.join(' · ')}
          </button>
        )}
        {official && agent === 'codex' && loggedIn && (
          <CodexQuotaLine key={`${statusKey}:${quotaRevision}:${s?.email ?? ''}:${s?.auth_method ?? ''}`} api={api} profileId={p.id} disabled={busy} />
        )}
        {(loggedIn || !official || agent === 'agy') && usage?.state === 'ok' && (
          <span className="small" style={{ display: 'block' }}>
            <UsageLine limits={usage.limits} />
            <span className="cprof-checked muted">
              {usage.stale && t('xprof.quota_stale')}
              {usage.stale && usage.at && ' · '}
              {usage.at && t('cprof.usage_auto_at', { at: chatTime(usage.at) })}
            </span>
          </span>
        )}
      </span>
      <span className="inline">
        {hasLogin &&
          (loggedIn || !s ? (
            hasOfficialUsage && (
              <Button variant="ghost" className="btn-sm" icon={Gauge} onClick={queryUsage} busy={q.busy} disabled={busy || !s} title={t(agent === 'agy' ? 'aprof.usage_hint' : 'cprof.usage_hint')}>
                {t('cprof.usage')}
              </Button>
            )
          ) : (
            !s.error && (
              <Button variant="ghost" className="btn-sm" icon={LogIn} onClick={() => onLogin(p)} disabled={busy}>
                {t('cprof.login')}
              </Button>
            )
          ))}
        {!official && p.quota && p.key_set && (
          <Button variant="ghost" className="btn-sm" icon={Gauge} onClick={queryUsage} busy={q.busy} disabled={busy} title={t('cprof.usage_hint_api')}>
            {t('cprof.usage')}
          </Button>
        )}
        {/* Claude Code、Antigravity、Codex 的官方账号（含只有 1 个本机默认账号时）已登录都可以退出登录 */}
        <PopMenu
            className="btn btn-ghost btn-icon btn-sm"
            label={t('action.more')}
            items={[
              hasLogin && loggedIn && { icon: LogIn, label: t('cprof.relogin'), onClick: () => onLogin(p) },
              agent === 'agy' && !loggedIn && s && !s.error && { icon: Gauge, label: t('cprof.usage'), onClick: queryUsage },
              !official && p.key_set && { icon: Server, label: t(p.team_enabled ? 'cprof.team_off' : 'cprof.team_on'), onClick: () => onTeam(p) },
              !isDefault && { icon: Check, label: t('cprof.make_default'), onClick: () => onDefault(p) },
              !official && p.route_revision && { label: t('model.route_probe'), hint: t('model.route_probe_hint'), disabled: check.busy, onClick: probe },
              { icon: SlidersHorizontal, label: t('tune.menu'), hint: t(`tune.menu_hint_${agent}`), onClick: () => onTune(p) },
              { label: t(p.kind === 'api' ? 'cprof.edit' : 'cprof.rename'), onClick: () => onEdit(p) },
              hasStatus && loggedIn && { icon: LogOut, label: t('cprof.logout'), danger: true, onClick: () => onLogout(p) },
              !(p.id === 'official' && (only || agent === 'codex' || agent === 'agy')) && { label: t(p.id === 'official' ? 'cprof.hide_builtin' : 'action.delete'), danger: true, onClick: () => onRemove(p) },
            ]}
          />
      </span>
    </li>
  );
}

function ProfilesCard(props) {
  const api = useApi();
  // The generic loader preserves old data during refresh. A different device must never inherit that snapshot.
  return <ProfilesCardForDevice key={`${props.agent}:${apiDeviceKey(api)}`} {...props} />;
}

function ProfilesCardForDevice({ agent, bare, title, strip, extra }) {
  const api = useApi();
  const { t } = useTranslation();
  const confirm = useConfirm();
  const toast = useToast();
  const cfg = AGENTS[agent];
  const device = usageDeviceKey(apiDeviceKey(api));
  const cacheKey = `${apiDeviceKey(api)}:${agent}`;
  const [loaded, loadErr, reload, loading] = useLoad(async () => {
    const result = await api.get(cfg.base);
    if (!Array.isArray(result?.profiles) || result.profiles.some(p => !p?.id)) throw new ApiError(0, 'INTERNAL');
    return result;
  }, [agent, cacheKey]);
  const [cached, setCached] = useState(() => readProfilesCache(cacheKey));
  useEffect(() => {
    setCached(readProfilesCache(cacheKey));
  }, [cacheKey]);
  useEffect(() => {
    if (loaded) {
      writeProfilesCache(cacheKey, loaded);
      setCached(loaded);
    }
  }, [loaded, cacheKey]);
  const data = cached ?? loaded;
  const error = data ? null : loadErr;
  const [form, setForm] = useState(null);
  // 登录完回来时重新问一遍登录状态
  const [nonce, setNonce] = useState(0);
  const [quotaRevisions, setQuotaRevisions] = useState({});
  const invalidateQuota = (id) => setQuotaRevisions((before) => ({ ...before, [id]: (before[id] ?? 0) + 1 }));
  const { busy, error: actErr, run } = useAction();
  // 从开始页的“管理”过来时滚到这里
  useEffect(() => {
    if (data && !strip && window.location.hash === `#${cfg.anchor}`) document.getElementById(cfg.anchor)?.scrollIntoView({ block: 'start' });
  }, [Boolean(data)]);
  useEffect(() => {
    const again = () => document.visibilityState === 'visible' && setNonce((n) => n + 1);
    document.addEventListener('visibilitychange', again);
    return () => document.removeEventListener('visibilitychange', again);
  }, [agent]);
  const apply = (r) => {
    if (r && Array.isArray(r.profiles)) {
      writeProfilesCache(cacheKey, r);
      setCached(r);
    }
    reload();
    window.dispatchEvent(new CustomEvent('ll-profiles-changed', { detail: { agent } }));
  };
  // 正在登录的账号（弹出登录框）
  const [loggingIn, setLoggingIn] = useState(null);
  const login = (p) => setLoggingIn(p);
  const logout = async (p) => {
    const name = profileName(t, p, agent);
    const ok = await confirm({
      title: t('cprof.logout_title', { name }),
      body: t(`${cfg.t}.logout_body`),
      confirm: t('cprof.logout'),
      danger: true,
    });
    if (!ok) return;
    const r = await run(() => api.post(`${cfg.base}/${p.id}/logout`, {}));
    if (r) {
      clearProfileUsage(device, agent, p.id);
      apply(r);
      invalidateQuota(p.id);
      setNonce((n) => n + 1);
      toast(t('cprof.logout_done', { name }));
    }
  };
  const setDefault = async (p) => {
    const r = await run(() => api.put(`${cfg.base}/default`, { id: p.id }));
    if (r) {
      apply(r);
      toast(t('cprof.default_set', { name: profileName(t, p, agent) }));
    }
  };
  const remove = async (p) => {
    const builtin = p.id === 'official';
    const ok = await confirm({
      title: t(builtin ? 'cprof.hide_builtin_title' : 'cprof.delete_title', { name: profileName(t, p, agent) }),
      body: t(builtin ? 'cprof.hide_builtin_body' : p.kind === 'api' ? `${cfg.t}.delete_body_api` : `${cfg.t}.delete_body_official`),
      confirm: t(builtin ? 'cprof.hide_builtin' : 'action.delete'),
      danger: true,
    });
    if (!ok) return;
    const r = await run(() => api.del(`${cfg.base}/${p.id}`));
    if (r) {
      clearProfileUsage(device, agent, p.id);
      apply(r);
    }
  };
  // 添加官方账号：不用先填什么，直接去登录；登录框没登录成功就关掉时删掉这个空账号
  const addOfficial = async () => {
    const r = await run(() => api.post(cfg.base, agent === 'agy' ? {} : { kind: 'official' }));
    const p = r?.profiles?.find((x) => x.id === r.added);
    if (!p) return;
    apply(r);
    setLoggingIn({ ...p, fresh: true });
  };
  const loginClosed = async (ok) => {
    const p = loggingIn;
    setLoggingIn(null);
    if (p?.fresh && !ok && agent !== 'codex') {
      const r = await api.del(`${cfg.base}/${p.id}`).catch(() => null);
      if (r) apply(r);
    } else reload();
    if (p) {
      if (ok || readProfileUsage(device, agent, p.id)?.state === 'logged_out') {
        clearProfileUsage(device, agent, p.id);
      }
      invalidateQuota(p.id);
    }
    setNonce((n) => n + 1);
  };
  const saved = (r) => {
    setForm(null);
    apply(r);
    toast(t('cprof.saved'));
  };
  const add =
    agent !== 'agy' ? (
      <PopMenu
        className="btn btn-secondary btn-sm"
        icon={Plus}
        text={t('cprof.add')}
        label={t('cprof.add')}
        items={[
          { icon: UserRound, label: t('cprof.add_official'), hint: t(`${cfg.t}.add_official_hint`), onClick: addOfficial },
          { icon: Server, label: t('cprof.add_api'), hint: t(`${cfg.t}.add_api_hint`), onClick: () => setForm({ kind: 'api' }) },
        ]}
      />
    ) : (
      <Button variant="secondary" className="btn-sm" icon={Plus} onClick={addOfficial} disabled={busy}>
        {t('aprof.add_official')}
      </Button>
    );
  return (
    <div id={bare ? undefined : cfg.anchor} className={bare ? 'cprof-bare' : 'anchor'}>
      <Shell bare={bare} title={title ?? t(`${cfg.t}.title`)} actions={data && add}>
        {/* AI 助手页的工具卡片：顶上是版本和更新（AgentUpdates.jsx 的工具条），下面一个小标题接账号列表 */}
        {strip}
        {strip ? <h3 className="agent-sec">{t(`${cfg.t}.section`)}</h3> : <p className="muted small">{t(`${cfg.t}.intro`)}</p>}
        <ErrorNote error={error ?? actErr} />
        {error && <Button variant="ghost" busy={loading} onClick={reload}>{t('crash.retry')}</Button>}
        {!data && !error && <Skeleton height={96} />}
        {data && (
          <ul className="list cprof-list">
            {data.profiles.map((p) => (
              <ProfileRow
                key={p.id}
                agent={agent}
                p={p}
                isDefault={p.id === data.default}
                busy={busy}
                nonce={nonce}
                quotaRevision={quotaRevisions[p.id] ?? 0}
                onTeam={async (profile) => {
                  const on = !profile.team_enabled;
                  if (on && !await confirm({ title: t('cprof.team_on'), body: t('cprof.team_detail', { name: profile.name }), confirm: t('action.confirm') })) return;
                  const r = await run(() => api.put(`/model-team/${agent}/${profile.id}`, { on }));
                  if (r) apply(r);
                }}
                onDefault={setDefault}
                onLogin={login}
                onLogout={logout}
                onEdit={(x) => setForm({ kind: x.kind || 'official', initial: x })}
                onTune={(x) => setForm({ kind: 'tune', initial: x })}
                onRemove={remove}
                only={data.profiles.length === 1}
              />
            ))}
          </ul>
        )}
        {extra}
        <p className="muted small" style={{ margin: '12px 0 0' }}>
          {t(strip ? 'cprof.default_note' : `${cfg.t}.note`)}
        </p>
      </Shell>
      {loggingIn && (agent === 'codex' ? <CodexLoginModal profile={loggingIn} onClose={loginClosed} /> : <LoginModal key={`${cacheKey}:${loggingIn.id}`} agent={agent} profile={loggingIn} onClose={loginClosed} />)}
      {form?.kind === 'tune' &&
        (agent === 'agy' ? <AgyTuningModal p={form.initial} onClose={() => setForm(null)} onSaved={saved} /> : <TuningModal agent={agent} p={form.initial} onClose={() => setForm(null)} onSaved={saved} />)}
      {form?.kind === 'official' && <OfficialForm agent={agent} initial={form.initial} onClose={() => setForm(null)} onSaved={saved} />}
      {form?.kind === 'api' && data && <ApiForm agent={agent} canRoute={data.model_proxy} initial={form.initial} accepted={Boolean(data.accepted_at)} onClose={() => setForm(null)} onSaved={saved} />}
    </div>
  );
}

/** 设置页里是一张卡片；弹窗里（`bare`）不要卡片的边框，标题由弹窗给，“添加”按钮放在列表上面 */
function Shell({ bare, title, actions, children }) {
  if (!bare) return <Card title={title} actions={actions}>{children}</Card>;
  return (
    <>
      {actions && <div className="cprof-bare-actions">{actions}</div>}
      {children}
    </>
  );
}

/** 对话页的“账号”弹窗用：列表、登录、添加、重新登录，跟设置页同一套 */
export function ProfilesList({ agent }) {
  return <ProfilesCard agent={agent} bare />;
}

/** AI 助手页“账号与模型”里一个工具的卡片：标题是工具名，`strip` 是版本和更新，`extra` 放这个工具的其它开关 */
export function AgentCard(props) {
  return <ProfilesCard {...props} />;
}

export default function ClaudeProfilesCard() {
  return <ProfilesCard agent="claude" />;
}

export function CodexProfilesCard() {
  return <ProfilesCard agent="codex" />;
}

export function AgyProfilesCard() {
  return <ProfilesCard agent="agy" />;
}

/**
 * 新建会话时选用哪个配置（开始页、新建终端表单）。`value` 为 null 表示用默认。
 * 那台电脑的客户端太旧（没有这个接口）、或者只有本机默认时什么都不显示。
 */
function ProfilePick({ agent, client, device, value, onChange, className = 'btn btn-plain start-adv' }) {
  const { t } = useTranslation();
  const { navigate } = useRouter();
  const cfg = AGENTS[agent];
  const key = `${apiDeviceKey(client)}:${agent}`;
  // 首帧复用账号管理页的快照。只有同一台电脑本次请求的结果能重置选择。
  const [response, setResponse] = useState(null);
  useEffect(() => {
    let live = true;
    client.get(cfg.base).catch(() => null).then((data) => {
      if (!live) return;
      const valid = Array.isArray(data?.profiles) ? data : null;
      if (valid) writeProfilesCache(key, valid);
      setResponse({ key, data: valid });
    });
    return () => { live = false; };
  }, [key, device]);
  const current = response?.key === key ? response.data : null;
  const data = current ?? readProfilesCache(key);
  if (!data && response?.key !== key && className === 'draft-chip') {
    return <button type="button" className={className} disabled aria-busy="true">{t(`${cfg.t}.pick_label`)}…</button>;
  }
  if (!data) return null;
  const def = data.profiles.find((p) => p.id === data.default);
  const cur = value ? data.profiles.find((p) => p.id === value) : def;
  if (data.profiles.length < 2 && cur) return null;
  return (
    <PopMenu
      className={className}
      icon={cur ? (p) => <KindIcon p={cur} {...p} /> : Server}
      text={cur ? profileName(t, cur, agent) : t(`${cfg.t}.pick_label`)}
      label={t(`${cfg.t}.pick_label`)}
      items={[

        ...data.profiles.map((p) => ({
          icon: (x) => <KindIcon p={p} {...x} />,
          label: profileName(t, p, agent),
          hint: p.id === def?.id ? t('cprof.default') : p.kind === 'api' ? p.base_url : undefined,
          checked: p.id === cur?.id,
          onClick: () => onChange(p.id),
        })),
        'sep',
        { label: t(`${cfg.t}.manage`), onClick: () => navigate(`/ai#${cfg.anchor}`) },
      ]}
    />
  );
}

export function ClaudeProfilePick(props) {
  return <ProfilePick agent="claude" {...props} />;
}

export function CodexProfilePick(props) {
  return <ProfilePick agent="codex" {...props} />;
}

export function AgyProfilePick(props) {
  return <ProfilePick agent="agy" {...props} />;
}
