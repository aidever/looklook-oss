// AI 工具版本：Claude Code、Codex、Antigravity 现在的版本、有没有新版本（“当前 → 新版本”）、一键更新，每个一个“自动更新”开关。
// AI 助手页“账号与模型”里每个工具一张卡片（AgentsSection）：卡片顶上是这里的工具条（版本、更新），下面是它的账号（ClaudeProfiles.jsx）。
// 设置 → 关于里也有入口。后端见 src/agent_update.rs：
// 按用户实际的安装方式更新（npm / pnpm / bun、Claude Code 安装脚本的 `claude update`、Homebrew、`agy update`）；
// 自动更新等到没有会话正在用这个工具时才装，不打断在跑的会话。装的进度和“一键安装”共用 `GET /tools/install/{tool}`。
import { CircleCheck, Download, RefreshCw, Wrench } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { LaunchIcon } from '../shared/brands.jsx';
import { api, deviceApi, selectedDevice } from '../shared/api.js';
import { errorText } from '../shared/i18n.js';
import { InstallSteps } from './Terminals.jsx';
import { Button, CopyButton, Note, Spinner, Switch, Time, useConfirm, useLoad, useToast } from '../shared/ui.jsx';

const NAMES = { claude: 'Claude Code', codex: 'Codex', agy: 'Antigravity' };

/** 上次更新的结果：成功、失败（能照着做的提示） */
function LastOutcome({ item }) {
  const { t } = useTranslation();
  const o = item.last;
  // 只说和现在有关的：成功的只在装上的就是那个版本时说；失败的只在还有这个新版本时说
  if (!o) return null;
  if (o.ok) {
    if (o.to !== item.version) return null;
    return (
      <p className="small muted">
        {t(o.auto ? 'aup.done_auto' : 'aup.done', { from: o.from ?? '?', to: o.to })} · <Time value={new Date(o.at).toISOString()} only="relative" />
      </p>
    );
  }
  // 装失败时 npm 可能已经把旧版删了（显示成“没装”）或弄坏了（broken），这时也要说清楚是更新失败
  if (o.error === 'mismatch') return <Note kind="warn">{t('aup.err.mismatch', { name: NAMES[item.tool], version: o.target })}</Note>;
  if (!(item.update || !item.installed || item.broken) || (item.latest && o.target !== item.latest && !item.broken)) return null;
  return (
    <Note kind={o.error === 'unchanged' ? 'info' : 'warn'}>
      {t(`aup.err.${o.error ?? 'failed'}`, { name: NAMES[item.tool], version: o.target })}
      {item.command && ['perm', 'busy', 'failed', 'node', 'network'].includes(o.error) && (
        <div className="between aup-cmd">
          <code className="mono small ellipsis">{item.command}</code>
          <CopyButton text={item.command} />
        </div>
      )}
    </Note>
  );
}

/** 卡片标题旁的状态：只在要你做点什么时出现（没装、有新版本、在装） */
export function ToolBadge({ item, running }) {
  const { t } = useTranslation();
  if (!item) return null;
  if (running || item.running) return <span className="badge badge-warn">{t(item.installed ? 'aup.updating' : 'aup.installing')}</span>;
  if (!item.installed) return <span className="badge">{t('aup.not_installed')}</span>;
  if (item.broken) return <span className="badge badge-danger">{t('aup.broken')}</span>;
  if (item.update) return <span className="badge badge-warn">{t('aup.new')}</span>;
  return null;
}

/**
 * 工具条：一行写版本和安装方式（上次更新成功的也写在这一行），右边是“自动更新”开关和“更新到 x”/“一键安装”。
 * 只有要你看的才另起一行：等会话空闲、更新失败、安装进度。
 */
export function ToolStrip({ item, os, checkedAt, checking, onCheck, onChanged, onAuto }) {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const [busy, setBusy] = useState('');
  const [job, setJob] = useState(null);
  const autoSeq = useRef(0);
  const autoChain = useRef(Promise.resolve());
  const running = item.running || job?.state === 'running';
  const name = NAMES[item.tool];

  // 在装：看进度；装完等后端记下结果再刷新（后端每 2 秒看一次任务、再查一遍版本）
  useEffect(() => {
    if (!running) return undefined;
    let done = false;
    const iv = setInterval(async () => {
      const j = await api.get(`/tools/install/${item.tool}`).catch(() => null);
      if (j) setJob(j);
      if (j && j.state !== 'running' && !done) {
        done = true;
        setTimeout(onChanged, 4000);
      }
    }, 1500);
    return () => clearInterval(iv);
  }, [running, item.tool]);

  // 立即更新开关状态，按顺序发给后端；连续点击跳过中间态，失败回滚
  const setAuto = (on) => {
    const seq = ++autoSeq.current;
    onAuto(item.tool, on);
    autoChain.current = autoChain.current.then(async () => {
      if (autoSeq.current !== seq) return;
      try {
        await api.put(`/agent-updates/${item.tool}`, { auto: on });
      } catch (e) {
        if (autoSeq.current === seq) onAuto(item.tool, !on);
        toast(errorText(t, e), 'error');
      }
    });
  };

  // 没装：一键用官方方式安装（Codex 缺 Node.js 时先自动装官方 Node.js）
  const install = async () => {
    setBusy('install');
    try {
      setJob(await api.post('/tools/install', { tool: item.tool }));
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy('');
    }
  };

  const source = item.source_id ? `?source=${encodeURIComponent(item.source_id)}` : '';
  const update = async () => {
    // 有会话正在用：说清楚现在更新会怎样，让用户选
    const using = item.busy || item.procs;
    if (using && !(await confirm({ title: t('aup.busy_title', { name }), body: t(os === 'windows' ? 'aup.busy_body_win' : 'aup.busy_body', { name, count: using }), confirm: t('aup.update_anyway') }))) return;
    setBusy('update');
    try {
      setJob(await api.post(`/agent-updates/${item.tool}/update${source}`));
    } catch (e) {
      toast(errorText(t, e), 'error');
      onChanged();
    } finally {
      setBusy('');
    }
  };

  // 修复 / 重新安装（更新中途断网导致包损坏、method 变 unknown 或版本异常时恢复）
  const repair = async () => {
    setBusy('repair');
    try {
      setJob(await api.post(`/agent-updates/${item.tool}/repair${source}`));
    } catch (e) {
      toast(errorText(t, e), 'error');
      onChanged();
    } finally {
      setBusy('');
    }
  };

  const o = item.last;
  const canRepair = item.installed && item.can_update && (item.broken || (o && !o.ok));

  // 自动更新开着、有新版本、在等会话空闲
  const waiting = item.auto && item.update && item.can_update && item.waiting && !running;
  // 上次更新成功、装上的就是那个版本：写在版本那一行后面
  const lastOk = o?.ok && o.to === item.version;
  const copies = item.alternatives ?? [];
  const versions = item.running_versions ?? [];
  const different = versions.some((version) => version !== item.version);

  return (
    <div className="tool-strip">
      <div className="tool-strip-row">
        <div className="tool-strip-info small">
          {item.installed ? (
            <>
              <span className="mono">
                {item.version ?? t('aup.unknown_version')}
                {item.update && (
                  <>
                    {' '}→ <b>{item.latest}</b>
                  </>
                )}
              </span>
              <span className="muted"> · {t(`aup.method.${item.method}`)}</span>
              {!item.update && !item.broken && item.latest && !running && (
                <span className="tool-strip-ok">
                  {' '}
                  · <CircleCheck size={13} aria-hidden="true" /> {t('aup.latest')}
                </span>
              )}
              {lastOk && !running && (
                <span className="muted">
                  {' '}
                  · {t(o.auto ? 'aup.done_auto_short' : 'aup.done_short')} <Time value={new Date(o.at).toISOString()} only="relative" />
                </span>
              )}
            </>
          ) : (
            <span className="muted">{t('aup.not_installed_hint')}</span>
          )}
          <span className="tool-strip-checked muted">
            {checkedAt ? (
              <>
                {t('aup.checked')} <Time value={new Date(checkedAt).toISOString()} only="relative" />
              </>
            ) : (
              t('aup.never_checked_short')
            )}
            {onCheck && (
              <button type="button" className="link-btn" onClick={onCheck} disabled={checking}>
                {checking ? <Spinner size={12} /> : <RefreshCw size={12} aria-hidden="true" />} {t('aup.check')}
              </button>
            )}
          </span>
        </div>
        {item.installed && (item.can_update || canRepair) && (
          <div className="tool-strip-ctl">
            {item.can_update && (
              <label className="aup-auto" title={t('aup.auto_on_hint')}>
                <Switch checked={item.auto} label={t('aup.auto_label', { name })} onChange={setAuto} />
                <span className="small">{t('aup.auto')}</span>
              </label>
            )}
            {item.can_update && item.update && !item.broken && (
              <Button className="btn-sm" busy={busy === 'update' || running} onClick={update}>
                {running ? t('aup.updating') : t('aup.update_to', { version: item.latest })}
              </Button>
            )}
            {canRepair && (
              <Button className="btn-sm" variant={item.broken ? 'primary' : 'ghost'} icon={Wrench} busy={busy === 'repair' || running} onClick={repair}>
                {running && busy === 'repair' ? t('aup.repairing') : t('aup.repair')}
              </Button>
            )}
          </div>
        )}
        {!item.installed && (
          <div className="tool-strip-ctl">
            <Button className="btn-sm" icon={Download} busy={busy === 'install' || running} onClick={install}>
              {running ? t('aup.installing') : t('aup.install')}
            </Button>
          </div>
        )}
      </div>
      {item.path && (
        <details className="tool-paths small">
          <summary>{copies.length ? t('aup.copies', { count: copies.length + 1 }) : t('aup.path')}</summary>
          <div>{t('aup.selected')}</div>
          <code>{item.path}</code>
          {versions.length > 0 && <div>{t('aup.runtime', { versions: versions.join(', ') })}</div>}
          {copies.length > 0 && <div>{t('aup.other_paths')}</div>}
          {copies.map((copy) => <code key={copy.path}>{copy.path}{copy.version && ` · ${copy.version}`}</code>)}
        </details>
      )}
      {different && <Note kind="info">{t('aup.runtime_diff', { versions: versions.join(', ') })}</Note>}
      {job?.steps?.length > 0 && job.state !== 'ok' && <InstallSteps steps={job.steps} />}
      {item.broken && item.can_update && !running && <Note kind="warn">{t('aup.broken_hint', { name })}</Note>}
      {item.installed && !item.can_update && <p className="small muted">{t(item.method === 'desktop' ? 'aup.desktop' : item.method === 'unknown' ? 'aup.manual' : 'aup.unknown_target', { name })}</p>}
      {waiting && <p className="small muted">{t(item.busy ? 'aup.waiting_busy' : 'aup.waiting_procs', { count: item.busy || item.procs, name })}</p>}
      {!item.installed && item.last && !item.last.ok && <p className="small muted">{t('aup.gone_after_fail', { name })}</p>}
      {!running && <LastOutcome item={{ ...item, last: o?.ok ? null : o }} />}
      {job && job.state !== 'ok' && job.output && <pre className="mono small ai-job">{job.output.slice(-2000)}</pre>}
    </div>
  );
}

/** Claude Code、Codex 有没装的：一个按钮装好（Node.js → Claude Code → Codex，装过的跳过），步骤和进度就在这里 */
export function SetupAll({ items, onChanged, card, device }) {
  const { t } = useTranslation();
  const toast = useToast();
  const client = deviceApi(device);
  const [job, setJob] = useState(null);
  const [busy, setBusy] = useState(false);
  const running = job?.state === 'running';
  useEffect(() => {
    // 打开页面时接上在跑的
    client.get('/tools/install/setup').then((j) => j?.state === 'running' && setJob(j), () => {});
  }, [device]);
  useEffect(() => {
    if (!running) return undefined;
    const iv = setInterval(async () => {
      const j = await client.get('/tools/install/setup').catch(() => null);
      if (j) setJob(j);
      if (j && j.state !== 'running') setTimeout(onChanged, 2000);
    }, 1500);
    return () => clearInterval(iv);
  }, [running, device]);
  const missing = items.filter((i) => ['claude', 'codex'].includes(i.tool) && !i.installed);
  if (!missing.length && !job) return null;
  const start = async () => {
    setBusy(true);
    try {
      setJob(await client.post('/tools/install', { tool: 'setup' }));
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  const row = (
    <div className="srow2 srow2-stack aup-row">
      <div className="srow2-text">
        <div className="srow2-label">{t('aup.setup_title')}</div>
        <div className="srow2-hint">{t('aup.setup_hint')}</div>
      </div>
      {job?.steps && <InstallSteps steps={job.steps} />}
      {(missing.length > 0 || job?.state === 'failed') && (
        <div className="aup-ctl">
          <Button className="btn-sm" icon={Download} busy={busy || running} onClick={start}>
            {running ? t('aup.installing') : job?.state === 'failed' ? t('tools.retry') : t('aup.setup_btn')}
          </Button>
        </div>
      )}
      {job && job.state !== 'ok' && job.output && <pre className="mono small ai-job">{job.output.slice(-2000)}</pre>}
    </div>
  );
  return card ? <section className="card">{row}</section> : row;
}

const AGENT_UPDATES_STORAGE_PREFIX = 'looklook.cache.agent_updates:';
const agentUpdatesMem = new Map();

function readAgentUpdatesCache(key) {
  if (agentUpdatesMem.has(key)) return agentUpdatesMem.get(key);
  try {
    const raw = sessionStorage.getItem(AGENT_UPDATES_STORAGE_PREFIX + key);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    if (parsed && Array.isArray(parsed.items)) {
      agentUpdatesMem.set(key, parsed);
      return parsed;
    }
  } catch {
    /* 忽略损坏或不可用的 sessionStorage */
  }
  return null;
}

function writeAgentUpdatesCache(key, value) {
  if (!value || !Array.isArray(value.items)) return;
  agentUpdatesMem.set(key, value);
  try {
    sessionStorage.setItem(AGENT_UPDATES_STORAGE_PREFIX + key, JSON.stringify(value));
  } catch {
    /* 存不了就只放内存 */
  }
}

/**
 * 三个工具的版本信息：整页取一次，各工具卡片共用；“自动更新”开关先改本地再发给后端。
 * 按设备做 SWR 本地缓存（先展示上次结果，后台静默更新），切换页签或重进页面不再闪骨架屏。
 * `check` 是“检查更新”：让后端马上去问一遍新版本。
 */
export function useAgentUpdates() {
  const cacheKey = selectedDevice() || 'local';
  const [loaded, error, reload] = useLoad(() => api.get('/agent-updates'), [cacheKey]);
  const [patched, setPatched] = useState(() => readAgentUpdatesCache(cacheKey));
  useEffect(() => {
    setPatched(readAgentUpdatesCache(cacheKey));
  }, [cacheKey]);
  useEffect(() => {
    if (loaded) {
      writeAgentUpdatesCache(cacheKey, loaded);
      setPatched(loaded);
    }
  }, [loaded, cacheKey]);
  const data = patched ?? loaded;
  const [checking, setChecking] = useState(false);
  const [checkError, setCheckError] = useState(null);
  const setAuto = (tool, on) => {
    setPatched((prev) => {
      const cur = prev ?? loaded;
      if (!cur) return cur;
      const next = { ...cur, items: cur.items.map((i) => (i.tool === tool ? { ...i, auto: on } : i)) };
      writeAgentUpdatesCache(cacheKey, next);
      return next;
    });
  };
  const check = async () => {
    setChecking(true);
    setCheckError(null);
    try {
      const next = await api.post('/agent-updates/check');
      if (next?.items) {
        writeAgentUpdatesCache(cacheKey, next);
        setPatched(next);
      } else reload();
    } catch (e) {
      setCheckError(e);
    } finally {
      setChecking(false);
    }
  };
  return { data, error: data ? null : error, reload, setAuto, check, checking, checkError };
}
