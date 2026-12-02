// AI 助手：和 AI 有关的设置都在这一页，按“想做什么”分五块，顶上五张卡片就是目录，各写着现在的状态：
// - 账号与模型：每个 AI 工具一张卡片，顶上是版本与更新（AgentUpdates.jsx），下面是它的账号 / 第三方接口（ClaudeProfiles.jsx）；再下面是用量；
// - 离开电脑也能用：AI 做完、要确认时通知你（飞书、Webhook），飞书机器人里直接和会话聊；
// - 工具与权限：MCP 接口（令牌、一键装进 Codex / Claude Code / Antigravity）和它给 AI 助手的工具，自动审批；
// - 宠物：对话界面角落的宠物。
// 以前在“设置”里的 #ai、#notify、#pet、#claude-accounts 等链接都转到这里（Settings.jsx）。
// MCP 开关远程也能改；令牌和装进 AI 助手只能直接在这台电脑上看、做（见 PagesMcp.jsx）。
import { BarChart3, Bell, Globe, MessageSquare, PawPrint, Server, ShieldCheck, Sparkles, UserCog } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api, selectedDevice } from '../shared/api.js';
import { errorText } from '../shared/i18n.js';
import { Link, useRouter } from '../shared/router.jsx';
import { Button, Card, CopyButton, ErrorNote, Skeleton, Switch, useAction, useLoad, useToast } from '../shared/ui.jsx';
import { More, PageHead, Row } from '../shared/page.jsx';
import { SetupAll, ToolBadge, ToolStrip, useAgentUpdates } from './AgentUpdates.jsx';
import { AgentCard } from './ClaudeProfiles.jsx';
import AiNetworkCheck from './AiNetworkCheck.jsx';
import { LaunchIcon } from '../shared/brands.jsx';
import GuardCard from './Guard.jsx';
import NotifySection from './Notify.jsx';
import McpCard from './PagesMcp.jsx';
import PetSection from './PetSettings.jsx';
import SkillsSection from './Skills.jsx';
import UsageStatsCard from './UsageStats.jsx';

const PAGE_TOOLS = ['list_mappings', 'find_mapping', 'ensure_mapping'];
const SSH_TOOLS = ['list_ssh_hosts', 'ssh_run'];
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
    // 官方安装命令；中文界面用国内源和中文（--lang zh），英文界面用 npm 官方源
    const mirror = i18n.language?.startsWith('en') ? 'official' : 'npmmirror';
    const j = await run(() => api.post('/tools/install', { tool: 'lark-cli', mirror }));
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

function ToolsCard({ version }) {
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
      <Row label={<span className="inline"><Globe size={16} aria-hidden="true" /> {t('ai.group_pages')}</span>} hint={t('ai.pages_hint')}>
        <span className={`badge ${mcp ? 'badge-ok' : ''}`}>{t(mcp ? 'ai.on' : 'ai.off')}</span>
      </Row>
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
        <ToolList names={PAGE_TOOLS} on={mcp} />
        <ToolList names={SSH_TOOLS} on={mcp && ssh} />
      </More>
    </Card>
  );
}

// 对话模式、助理、后台小任务起的 `claude -p` 报给 Anthropic 的入口名（默认 sdk-cli，打开报 looklook；src/chat/claude_sdk.rs identity_env）。
// 只摆事实：社区实测、官方说法、打开前要知道的，链接都给原文，不替用户下结论（docs/CLAUDE_SDK.md「入口名」）
const EP_LINKS = {
  issue: 'https://github.com/anthropics/claude-code/issues/97074',
  t3issue: 'https://github.com/pingdotgg/t3code/issues/24649',
  t3pr: 'https://github.com/pingdotgg/t3code/pull/28410',
  help: 'https://support.claude.com/en/articles/15036540',
  legal: 'https://code.claude.com/docs/en/legal-and-compliance',
};

function Ext({ href, children }) {
  return (
    <a href={href} target="_blank" rel="noreferrer">
      {children}
    </a>
  );
}

/** Claude Code 卡片里的一项：入口名开关 + 收起来的来龙去脉 */
function ClaudeEntrypoint() {
  const { t } = useTranslation();
  const toast = useToast();
  const [s, error, reload] = useLoad(() => api.get('/settings'), []);
  const [busy, setBusy] = useState(false);
  if (error) return <ErrorNote error={error} />;
  if (!s) return null;
  const set = async (on) => {
    setBusy(true);
    try {
      await api.put('/settings', { claude_entrypoint: on });
      reload();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  const item = (key, link, label) => (
    <li>
      <Ext href={EP_LINKS[link]}>{label}</Ext>
      {t('ai.ep.colon')}
      {t(`ai.ep.${key}`)}
    </li>
  );
  return (
    <div id="claude-entrypoint" className="agent-extra anchor">
      <Row label={t('ai.ep.switch')} hint={t('ai.ep.hint')}>
        <Switch checked={Boolean(s.claude_entrypoint)} disabled={busy} label={t('ai.ep.switch')} onChange={set} />
      </Row>
      <More summary={t('ai.ep.why')}>
        <div className="ep-notes small">
          <p>{t('ai.ep.what')}</p>
          <h4>{t('ai.ep.reports')}</h4>
          <ul>
            {item('r_issue', 'issue', 'anthropics/claude-code#97074')}
            {item('r_t3issue', 't3issue', 'pingdotgg/t3code#24649')}
            {item('r_t3pr', 't3pr', 'pingdotgg/t3code#28410')}
          </ul>
          <h4>{t('ai.ep.official')}</h4>
          <ul>
            <li>{t('ai.ep.o_none')}</li>
            {item('o_help', 'help', t('ai.ep.help_title'))}
            {item('o_legal', 'legal', t('ai.ep.legal_title'))}
          </ul>
          <h4>{t('ai.ep.know')}</h4>
          <ul>
            <li>{t('ai.ep.k_honest')}</li>
            <li>{t('ai.ep.k_nopromise')}</li>
            <li>{t('ai.ep.k_behavior')}</li>
            <li>{t('ai.ep.k_scope')}</li>
          </ul>
          <p className="muted">{t('ai.ep.checked')}</p>
        </div>
      </More>
    </div>
  );
}

const AGENT_NAMES = { claude: 'Claude Code', codex: 'Codex', agy: 'Antigravity' };
// 账号与模型分页签：一次只看一个工具（版本、更新、账号在一张卡片里）或用量，不用一路往下滑
const AGENT_TABS = ['claude', 'codex', 'agy', 'usage'];
// 页签落在地址的锚点上（以前的链接照样能直接打开对应的页签）
const TAB_ANCHOR = { claude: 'claude-accounts', codex: 'codex-profiles', agy: 'agy-accounts', usage: 'usage' };
const ANCHOR_TAB = { 'claude-accounts': 'claude', 'claude-entrypoint': 'claude', 'codex-profiles': 'codex', 'agy-accounts': 'agy', usage: 'usage' };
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
function AgentsSection() {
  const { t } = useTranslation();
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
    navigate(`/ai#${TAB_ANCHOR[id]}`, { replace: true });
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
              {id === 'usage' ? <BarChart3 size={18} aria-hidden="true" /> : <LaunchIcon launch={id} size={18} />}
              <span className="ellipsis">{id === 'usage' ? t('ai.usage_tab') : AGENT_NAMES[id]}</span>
              {attn && <i className="agent-tab-dot" title={t(it.installed ? 'aup.new' : 'aup.not_installed')} />}
            </button>
          );
        })}
      </div>
      {tab === 'usage' ? (
        <UsageStatsCard />
      ) : (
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
          extra={tab === 'claude' && <ClaudeEntrypoint />}
        />
      )}
      <AiNetworkCheck id="ai-network-check-hub" />
    </>
  );
}

const HUB = [
  { id: 'accounts', icon: UserCog },
  { id: 'remote', icon: Bell },
  { id: 'tools', icon: ShieldCheck },
  { id: 'skills', icon: Sparkles },
  { id: 'pet', icon: PawPrint },
];
// 别处（包括以前设置页里）的锚点落到哪一块
const HUB_ALIAS = {
  ai: 'accounts',
  model: 'accounts',
  'claude-accounts': 'accounts',
  'codex-profiles': 'accounts',
  'agy-accounts': 'accounts',
  usage: 'accounts',
  updates: 'accounts',
  'agent-updates': 'accounts',
  'claude-entrypoint': 'accounts',
  notify: 'remote',
  feishu: 'remote',
  mcp: 'tools',
  guard: 'tools',
};
/** 这些锚点以前在设置页，现在在这一页（Settings.jsx 收到了就转过来） */
export const MOVED_TO_AI = new Set([...Object.keys(HUB_ALIAS), 'pet']);

function hubOf(hash) {
  const h = hash.replace(/^#/, '');
  const id = HUB_ALIAS[h] ?? h;
  return HUB.some((x) => x.id === id) ? id : 'accounts';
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
function useHubStatus(version) {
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

export default function AiPage() {
  const { t } = useTranslation();
  const { hash, navigate } = useRouter();
  const hub = hubOf(hash);
  // MCP 开关一变，工具卡片跟着刷新；换一块时顶上的状态也重新取
  const [version, setVersion] = useState(0);
  const status = useHubStatus(`${hub}:${version}`);
  const go = (id) => navigate(`/ai#${id}`, { replace: true });
  // 账号与模型按页签分开了，不用滚；工具与权限里的自动审批、Claude Code 卡片里的入口名还是滚过去
  useEffect(() => {
    const target = hash === '#guard' ? 'guard' : hash === '#claude-entrypoint' ? 'claude-entrypoint' : null;
    if (target) setTimeout(() => document.getElementById(target)?.scrollIntoView({ behavior: 'smooth', block: 'start' }), 50);
  }, [hash]);
  // 窄屏分区是一排横滑的：选中的那块滑到看得见的地方（只横向，不带着整页滚）
  useEffect(() => {
    const el = document.querySelector('.ai-hub-item.active');
    const row = el?.parentElement;
    if (!el || row.scrollWidth <= row.clientWidth) return;
    const r = el.getBoundingClientRect();
    const box = row.getBoundingClientRect();
    if (r.left < box.left) row.scrollBy({ left: r.left - box.left - 8, behavior: 'smooth' });
    else if (r.right > box.right) row.scrollBy({ left: r.right - box.right + 8, behavior: 'smooth' });
  }, [hub]);
  return (
    <>
      <PageHead title={t('ai.title')} sub={t('ai.hub.intro')} help="ai" perDevice />
      <nav className="ai-hub" aria-label={t('ai.title')}>
        {HUB.map(({ id, icon: Icon }) => {
          const s = status[id];
          return (
            <a
              key={id}
              href={`/ai#${id}`}
              className={`ai-hub-item${hub === id ? ' active' : ''}`}
              title={t(`ai.hub.${id}_desc`)}
              aria-current={hub === id ? 'page' : undefined}
              onClick={(e) => {
                e.preventDefault();
                go(id);
              }}
            >
              <span className="ai-hub-icon" aria-hidden="true">
                <Icon size={18} />
              </span>
              <span className="ai-hub-text">
                <b>{t(`ai.hub.${id}`)}</b>
                {s && (
                  <span className={`ai-hub-state small${s.ok ? ' ok' : ''}${s.warn ? ' warn' : ''}`}>
                    <i aria-hidden="true" />
                    <span>{s.text}</span>
                  </span>
                )}
              </span>
            </a>
          );
        })}
      </nav>
      {hub === 'accounts' && (
        <>
          <AgentsSection />
        </>
      )}
      {hub === 'remote' && <NotifySection />}
      {hub === 'tools' && (
        <>
          <McpCard onChange={() => setVersion((v) => v + 1)} />
          <ToolsCard version={version} />
          <GuardCard />
        </>
      )}
      {hub === 'skills' && <SkillsSection onChange={() => setVersion((v) => v + 1)} />}
      {hub === 'pet' && <PetSection />}
    </>
  );
}
