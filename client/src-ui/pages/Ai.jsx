// AI 账号与模型（设置窗口的“AI”分类，Settings.jsx 里用）：每个 AI 工具一张卡片，顶上是版本与更新（AgentUpdates.jsx），
// 下面是它的账号 / 第三方接口（ClaudeProfiles.jsx），再下面是用量。ToolsCard 是 MCP 给 AI 助手的工具（权限与工具分类）。
// useHubStatus 给设置窗口左栏的小红点用（飞书断了等）。MCP 开关远程也能改；令牌和装进 AI 助手只能直接在这台电脑上看、做（见 McpCard.jsx）。
import { BarChart3, Languages, MessageSquare, Server } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api, selectedDevice } from '../shared/api.js';
import { errorText } from '../shared/i18n.js';
import { Link, useRouter } from '../shared/router.jsx';
import { Button, Card, CopyButton, ErrorNote, Skeleton, Switch, useAction, useLoad, useToast } from '../shared/ui.jsx';
import { More, Row } from '../shared/page.jsx';
import { SetupAll, ToolBadge, ToolStrip, useAgentUpdates } from './AgentUpdates.jsx';
import { AgentCard } from './ClaudeProfiles.jsx';
import { LaunchIcon } from '../shared/brands.jsx';
import { can, useMe } from '../shared/me.jsx';
import LocalCliBridgeCard from './LocalCliBridgeCard.jsx';
import McpCard from './McpCard.jsx';
import { TranslatorSettings } from './TranslatorSettings.jsx';
import UsageStatsCard from './UsageStats.jsx';

const SSH_TOOLS = ['list_ssh_hosts', 'ssh_run', 'ssh_upload', 'ssh_download'];
// 飞书 CLI：官方安装命令（一键安装在 src/lark_cli.rs，加了 --lang）、第一次登录（AI 助手照官方技能做，也可以自己跑）
const LARK_INSTALL = 'npx @larksuite/cli@latest install';
const LARK_LOGIN = ['lark-cli config init --new', 'lark-cli auth login --recommend'];

function ToolList({ names, on }) {
  const { t } = useTranslation();
  return (
    <ul className="ai-tools">
      {names.map((n) => (
        // 先说能做什么；工具名是给想对照日志的人看的，放后面、淡一点
        <li key={n} className={on ? '' : 'off'}>
          <span className="small">{t(`ai.tool.${n}`)}</span>
          <code className="mono">{n}</code>
        </li>
      ))}
    </ul>
  );
}

// 飞书：不给看看的应用申请用户权限，引导装飞书官方的 lark-cli（带技能，Claude Code、Codex 装好就会用），
// 以你本人的身份读群聊和私聊、找人、读写云文档、发消息都交给它
function LarkGroup() {
  const { t, i18n } = useTranslation();
  const [tools, error, reload] = useLoad(() => api.get('/tools'), []);
  const { busy, error: actError, run } = useAction();
  const [job, setJob] = useState(null);
  const running = job?.state === 'running';
  useEffect(() => {
    if (!running) return undefined;
    const iv = setInterval(async () => {
      const j = await api.get('/tools/install/lark-cli').catch(() => null);
      if (j) setJob(j);
      if (j?.state !== 'running') reload();
    }, 1500);
    return () => clearInterval(iv);
  }, [running]);
  const install = async () => {
    // 官方安装命令；中文界面 --lang zh，英文界面 --lang en，均走 npm 官方源
    const lang = i18n.language?.startsWith('en') ? 'en' : 'zh';
    const j = await run(() => api.post('/tools/install', { tool: 'lark-cli', lang }));
    if (j) setJob(j);
  };
  const path = tools?.tools?.['lark-cli'];
  let body;
  if (error) body = <ErrorNote error={error} />;
  else if (!tools) body = <Skeleton height={40} />;
  else if (path)
    body = (
      <>
        <p className="small">{t('ai.lark_installed')}</p>
        <p className="small muted">{t('ai.lark_login_hint')}</p>
        {LARK_LOGIN.map((c) => (
          <div key={c} className="between" style={{ gap: 8 }}>
            <code className="mono small ellipsis">{c}</code>
            <CopyButton text={c} />
          </div>
        ))}
      </>
    );
  else
    body = (
      <>
        <div className="nt-actions">
          <Button className="btn-sm" busy={busy || running} disabled={!tools.tools?.npm && !tools.can_install_node} onClick={install}>
            {t('ai.lark_install')}
          </Button>
          <CopyButton text={LARK_INSTALL} label={t('ai.lark_copy')} />
        </div>
        {!tools.tools?.npm && !tools.can_install_node && <p className="small muted">{t('ai.lark_need_node')}</p>}
      </>
    );
  return (
    <div className="srow2 srow2-stack">
      <div className="srow2-text">
        <div className="srow2-label between">
          <span className="inline">
            <MessageSquare size={16} aria-hidden="true" /> {t('ai.group_feishu')}
          </span>
          {tools && <span className={`badge ${path ? 'badge-ok' : ''}`}>{t(path ? 'ai.lark_badge_ok' : 'ai.lark_badge_none')}</span>}
        </div>
        <div className="srow2-hint">{t('ai.lark_intro')}</div>
      </div>
      {body}
      {job && job.state !== 'ok' && <pre className="mono small ai-job">{job.output.slice(-2000)}</pre>}
      <ErrorNote error={actError} />
    </div>
  );
}

export function ToolsCard({ version }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [data, error, reload] = useLoad(() => api.get('/ssh/hosts'), [version]);
  const [busy, setBusy] = useState(null);
  if (error) return <ErrorNote error={error} />;
  if (!data) return <Skeleton height={200} />;
  const { mcp, ssh } = data.ai;
  const run = async (key, fn) => {
    setBusy(key);
    try {
      await fn();
      reload();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(null);
    }
  };
  const allowed = data.items.filter((h) => h.allow_ai).length;
  // 每样工具一行：能做什么、现在能不能用。逐台主机的开关在 SSH 主机页，工具的函数名收在最下面
  return (
    <Card title={t('ai.tools_title')} sub={mcp ? null : t('ai.tools_off')}>
      <Row
        label={<span className="inline"><Server size={16} aria-hidden="true" /> {t('ai.group_ssh')}</span>}
        hint={
          data.items.length === 0 ? (
            <>
              {t('ai.no_hosts')} <Link to="/ssh">{t('nav.ssh')}</Link>
            </>
          ) : (
            <>
              {t('ai.hosts_count', { n: allowed, total: data.items.length })} · <Link to="/ssh">{t('ai.hosts_manage')}</Link>
            </>
          )
        }
      >
        <Switch checked={ssh} disabled={busy === 'ssh'} label={t('ai.ssh_switch')} onChange={(on) => run('ssh', () => api.put('/mcp', { ssh: on }))} />
      </Row>
      <LarkGroup />
      <More summary={t('ai.tool_names')}>
        <ToolList names={SSH_TOOLS} on={mcp && ssh} />
      </More>
    </Card>
  );
}

const AGENT_NAMES = { claude: 'Claude Code', codex: 'Codex', agy: 'Antigravity' };
// 账号与模型分页签：一次只看一个工具（版本、更新、账号在一张卡片里）或用量，不用一路往下滑
const AGENT_TABS = ['claude', 'codex', 'agy', 'usage', 'translator'];
// 页签落在地址的锚点上（以前的链接照样能直接打开对应的页签）
const TAB_ANCHOR = { claude: 'claude-accounts', codex: 'codex-profiles', agy: 'agy-accounts', usage: 'usage', translator: 'translator' };
const ANCHOR_TAB = {
  'claude-accounts': 'claude',
  'claude-entrypoint': 'claude',
  'codex-profiles': 'codex',
  'agy-accounts': 'agy',
  usage: 'usage',
  translator: 'translator',
};
const TAB_KEY = 'looklook.ai.accounts_tab';

function savedTab() {
  try {
    const v = localStorage.getItem(TAB_KEY);
    return AGENT_TABS.includes(v) ? v : 'claude';
  } catch {
    return 'claude';
  }
}

/** 账号与模型：顶上一排页签（Claude Code / Codex / Antigravity / 用量），下面是选中的那一个 */
export function AgentsSection() {
  const { t } = useTranslation();
  const me = useMe();
  const { hash, navigate } = useRouter();
  const u = useAgentUpdates();
  const items = u.data?.items;
  const tab = ANCHOR_TAB[hash.replace(/^#/, '')] ?? savedTab();
  const pick = (id) => {
    try {
      localStorage.setItem(TAB_KEY, id);
    } catch {
      /* 记不住也没关系 */
    }
    navigate(`/settings#${TAB_ANCHOR[id]}`, { replace: true });
  };
  const item = items?.find((i) => i.tool === tab);
  return (
    <>
      {items && <SetupAll items={items} onChanged={u.reload} card />}
      <div className="agent-tabs" role="tablist" aria-label={t('ai.hub.accounts')}>
        {AGENT_TABS.map((id) => {
          const it = items?.find((i) => i.tool === id);
          // 要你处理的（有新版本、没装）在页签上点个点
          const attn = it && !it.running && (it.update || !it.installed);
          return (
            <button key={id} type="button" role="tab" aria-selected={tab === id} className="agent-tab" onClick={() => pick(id)}>
              {id === 'usage' ? (
                <BarChart3 size={18} aria-hidden="true" />
              ) : id === 'translator' ? (
                <Languages size={18} aria-hidden="true" />
              ) : (
                <LaunchIcon launch={id} size={18} />
              )}
              <span className="ellipsis">
                {id === 'usage' ? t('ai.usage_tab') : id === 'translator' ? t('ai.translator_tab') : AGENT_NAMES[id]}
              </span>
              {attn && <i className="agent-tab-dot" title={t(it.installed ? 'aup.new' : 'aup.not_installed')} />}
            </button>
          );
        })}
      </div>
      {tab === 'usage' ? (
        <UsageStatsCard />
      ) : tab === 'translator' ? (
        <TranslatorSettings />
      ) : (
        <div className="ai-agent-stack">
          <AgentCard
            key={tab}
            agent={tab}
            title={
              <span className="agent-title">
                <LaunchIcon launch={tab} size={20} />
                {AGENT_NAMES[tab]}
                <ToolBadge item={item} />
              </span>
            }
            strip={
              u.error || u.checkError ? (
                <ErrorNote error={u.error ?? u.checkError} />
              ) : item ? (
                <ToolStrip item={item} os={u.data.os} checkedAt={u.data.checked_at} checking={u.checking} onCheck={u.check} onChanged={u.reload} onAuto={u.setAuto} />
              ) : (
                <Skeleton height={52} />
              )
            }
          />
          {(tab === 'claude' || tab === 'codex') && can(me, 'manage') && <LocalCliBridgeCard agent={tab} />}
        </div>
      )}
    </>
  );
}

const hubStatusCache = new Map();

function formatHubSummary(t, sum) {
  const c = sum.accounts?.claude ?? 0;
  const x = sum.accounts?.codex ?? 0;
  const a = sum.accounts?.agy ?? 0;
  const r = sum.remote;
  const petCount = sum.pet?.count;
  const skillCount = sum.skills?.user_count ?? 0;
  return {
    accounts: sum.accounts ? { text: c + x + a ? (a ? t('ai.hub.accounts_n_all', { claude: c, codex: x, agy: a }) : t('ai.hub.accounts_n', { claude: c, codex: x })) : t('ai.hub.accounts_none'), ok: c + x + a > 0 } : null,
    remote: r
      ? r.feishu_bound
        ? r.connected === false && r.error
          ? { text: t('ai.hub.feishu_down'), warn: true }
          : { text: t('ai.hub.feishu_on'), ok: true }
        : r.hooks
          ? { text: t('ai.hub.hooks_n', { count: r.hooks }), ok: true }
          : { text: t('ai.hub.remote_none') }
      : null,
    tools: sum.tools ? (sum.tools.mcp_enabled ? { text: t('ai.hub.mcp_on'), ok: true } : { text: t('ai.hub.mcp_off') }) : null,
    skills: sum.skills ? (skillCount ? { text: t('ai.hub.skills_n', { count: skillCount }), ok: true } : { text: t('ai.hub.skills_none') }) : null,
    pet: sum.pet
      ? sum.pet.enabled && petCount !== 0
        ? { text: t('ai.hub.pet_on'), ok: true }
        : { text: petCount === 0 ? t('ai.hub.pet_none') : t('ai.hub.pet_off') }
      : null,
  };
}

/** 顶上五张卡片的状态：优先走单个轻量汇总接口 `/ai/summary` 并稍后发出，避免在远程电脑队列里堵住主卡片；旧版客户端自动回退到分接口 */
export function useHubStatus(version) {
  const { t } = useTranslation();
  const cacheKey = selectedDevice() || 'local';
  const [st, setSt] = useState(() => {
    const cached = hubStatusCache.get(cacheKey);
    return cached ? formatHubSummary(t, cached) : {};
  });
  useEffect(() => {
    let alive = true;
    const applySummary = (sum) => {
      if (!alive || !sum) return;
      hubStatusCache.set(cacheKey, sum);
      setSt(formatHubSummary(t, sum));
    };
    const fetchLegacy = async () => {
      const get = (u) => api.get(u).catch(() => null);
      const [cp, xp, ap, n, m, ps, pets, sk] = await Promise.all([
        get('/claude-profiles'),
        get('/codex-profiles'),
        get('/agy-profiles'),
        get('/notify'),
        get('/mcp'),
        get('/pets/settings'),
        get('/pets'),
        get('/skills'),
      ]);
      if (!alive) return;
      applySummary({
        accounts: cp || xp || ap ? { claude: cp?.profiles?.length ?? 0, codex: xp?.profiles?.length ?? 0, agy: ap?.profiles?.length ?? 0 } : null,
        remote: n
          ? {
              feishu_bound: Boolean(n.feishu?.bound),
              connected: n.status?.connected,
              error: n.status?.error,
              hooks: n.hooks?.length ?? 0,
            }
          : null,
        tools: m ? { mcp_enabled: Boolean(m.enabled) } : null,
        skills: sk ? { user_count: sk.items?.filter((x) => x.source === 'user').length ?? 0 } : null,
        pet: ps ? { enabled: Boolean(ps.enabled), count: pets?.items?.length } : null,
      });
    };
    // 稍让主卡片（如 /agy-profiles、/agent-updates）先进跨设备队列，避免顶部辅助状态占满并发槽
    const timer = setTimeout(() => {
      api
        .get('/ai/summary')
        .then(applySummary)
        .catch(() => alive && fetchLegacy());
    }, 80);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [version, t, cacheKey]);
  return st;
}
