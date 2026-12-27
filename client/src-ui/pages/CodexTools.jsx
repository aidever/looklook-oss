import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { ArrowLeft, Blocks, ChevronRight, ExternalLink, Plug, RefreshCw, Search, Sparkles } from 'lucide-react';
import { api, deviceApi, terminalDevice } from '../shared/api.js';
import { errorText } from '../shared/i18n.js';
import { Button, Drawer, ErrorNote, Modal, Note, useConfirm, useLoad, useToast } from '../shared/ui.jsx';
import { touchUi, useLayer } from '../shared/layers.js';
import { authLink, filteredTools, needsLogin } from '../shared/codexTools.js';
import { McpLogin, PluginMarkets } from './ChatManage.jsx';
import SkillsSection, { SkillsApi } from './Skills.jsx';

const tabs = ['all', 'plugins', 'skills', 'connections', 'market'];
const icons = { plugins: Blocks, skills: Sparkles, connections: Plug, market: Blocks };
const path = (id, endpoint) => `/instances/${id}/chat/${endpoint}`;

function Retry({ error, reload }) {
  const { t } = useTranslation();
  return <div className="ct-retry"><ErrorNote error={error} /><Button variant="secondary" onClick={reload}>{t('skills.retry')}</Button></div>;
}

function ToolList({ id, kind, query, pick, onManage, marketOp, busy }) {
  const { t } = useTranslation();
  const endpoint = { plugins: 'plugins?installed_only=true', market: 'plugins', skills: 'codex-skills', connections: 'codex-mcp' }[kind];
  const [data, error, reload, loading] = useLoad(() => api.get(path(id, endpoint)), [id, endpoint]);
  const [limit, setLimit] = useState(40);
  useEffect(() => setLimit(40), [query]);
  const rows = useMemo(() => filteredTools(data?.items ?? data?.installed ?? [], query), [data, query]);
  const available = useMemo(() => {
    if (kind !== 'market' || !data) return [];
    const have = new Set(data.installed?.map(x => x.id));
    return filteredTools(data.available ?? [], query).filter(x => !have.has(x.id));
  }, [kind, data, query]);
  const list = kind === 'market' ? available : rows;
  const Icon = icons[kind];
  return <section className="ct-group">
    <div className="ct-line">
      <h3>{t(`ct.${kind}`)}{data && ' · ' + list.length}</h3>
      <Button icon={RefreshCw} variant="plain" aria-label={t('action.refresh')} busy={loading} disabled={busy} onClick={reload} />
    </div>
    {error && <Retry error={error} reload={reload} />}
    {data && !list.length && <p className="chat-note">{t(query ? 'ct.noMatch' : kind === 'connections' ? 'chat.config_mcp_empty' : kind === 'plugins' ? 'chat.plugins_empty' : 'ct.empty')}</p>}
    {list.slice(0, limit).map(x => {
      const state = kind === 'market' ? (x.available === false ? t('ct.unavailable') : t('chat.plugin_install'))
        : kind === 'connections' ? (needsLogin(x) ? t('chat.mcp_needs-auth') : t(`chat.cmcp_${x.status}`, { defaultValue: x.status || (x.tools ? t('ct.listed') : '—') }))
        : t(x.enabled === false ? 'ct.off' : 'ct.on');
      return <button type="button" className="ct-row" key={x.path && kind === 'skills' ? x.path : x.id ?? x.name} onClick={() => pick({ ...x, kind })}>
        <span className="ct-icon"><Icon size={18} /></span>
        <span className="ct-name"><b>{x.name || x.id}</b>
          <small>{kind === 'connections' ? t('chat.mcp_tools', { count: x.tools }) : x.description || x.market || x.scope}</small>
        </span>
        <span className={needsLogin(x) || x.status === 'failed' ? 'ct-warn' : 'ct-state'}>{state}</span><ChevronRight size={14} />
      </button>;
    })}
    {list.length > limit && <Button variant="plain" onClick={() => setLimit(limit + 40)}>{t('action.more')}</Button>}
    {kind === 'skills' && <Button variant="plain" onClick={onManage}>{t('ct.manageSkills')}</Button>}
    {kind === 'connections' && <details><summary>{t('ct.setup')}</summary><p className="chat-note">{t('chat.codex_config_note')}</p></details>}
    {kind === 'market' && data && <details><summary>{t('chat.plugin_markets')}</summary>
      <PluginMarkets data={data} busy={busy} onOp={async (key, body) => {
        const r = await marketOp(key, body);
        if (r) reload();
        return r;
      }} />
    </details>}
  </section>;
}

function SkillSource({ id, tool, changed }) {
  const { t } = useTranslation();
  const client = deviceApi(terminalDevice(id));
  const [doc, error, reload] = useLoad(() => client.get('/fs/read?len=262144&path=' + encodeURIComponent(tool.path)), [id, tool.path]);
  const [draft, setDraft] = useState(null);
  const [saving, setSaving] = useState(false);
  const toast = useToast();
  const confirm = useConfirm();
  if (error) return <Retry error={error} reload={reload} />;
  if (!doc) return <p>{t('common.loading')}</p>;
  const editable = tool.scope === 'user' && /[/\\]SKILL\.md$/i.test(tool.path) && doc.text != null &&
    doc.offset === 0 && doc.end === doc.size && doc.mtime_ms > 0 && doc.eol !== 'mixed';
  const save = async () => {
    if (!await confirm({ title: t('ct.saveSkill'), body: tool.path, confirm: t('action.save') })) return;
    setSaving(true);
    try {
      await client.post('/fs/write', { path: tool.path, content: draft, if_mtime: doc.mtime_ms, encoding: doc.encoding, eol: doc.eol, bom: doc.bom });
      toast(t('common.saved'), 'ok');
      setDraft(null);
      changed();
      reload();
    } catch (e) { toast(errorText(t, e), 'error'); }
    finally { setSaving(false); }
  };
  return <div className="stack">
    <code className="small">{tool.path}</code>
    {draft === null ? <>
      <pre className="log-box skill-raw">{doc.text}</pre>
      {doc.end < doc.size && <small>{t('skills.truncated')}</small>}
      {editable && <Button variant="secondary" onClick={() => setDraft(doc.text)}>{t('ct.editSkill')}</Button>}
    </> : <>
      <textarea aria-label="SKILL.md" className="chat-field ct-edit" value={draft} onChange={e => setDraft(e.target.value)} disabled={saving} />
      <div className="chat-acts">
        <Button disabled={saving} variant="ghost" onClick={() => setDraft(null)}>{t('action.cancel')}</Button>
        <Button busy={saving} disabled={!draft.trim() || draft === doc.text} onClick={save}>{t('action.save')}</Button>
      </div>
    </>}
  </div>;
}

function Connection({ id, tool, refresh, onUse }) {
  const { t } = useTranslation();
  const [login, setLogin] = useState(false);
  const [state, error, reload, loading] = useLoad(() => api.get(path(id, 'codex-mcp')), [id]);
  const m = state?.items?.find(x => x.name === tool.name);
  if (error) return <Retry error={error} reload={reload} />;
  return <>
    <div className="ct-line">
      <b>{loading ? t('common.loading') : !m ? t('ct.unavailable') : needsLogin(m) ? t('chat.mcp_needs-auth') : t(`chat.cmcp_${m.status}`, { defaultValue: m.status || (m.tools ? t('ct.listed') : '—') })}</b>
      <Button variant="secondary" icon={RefreshCw} disabled={loading || login} onClick={() => { reload(); refresh(); }}>{t('ct.check')}</Button>
    </div>
    {m?.error && <Note kind="warn">{String(m.error)}</Note>}
    {m && needsLogin(m) && !login && <Button onClick={() => setLogin(true)}>{t('chat.mcp_login')}</Button>}
    {login && <McpLogin name={tool.name}
      start={() => api.post(path(id, 'codex-mcp/login'), { name: tool.name })}
      submit={url => api.post(path(id, 'oauth-forward'), { url })}
      onCancel={() => setLogin(false)}
      onDone={() => { setLogin(false); reload(); refresh(); }} />}
    {m && !loading && !needsLogin(m) && !m.error && (m.status === 'connected' || (!m.status && m.tools > 0)) && <Button onClick={onUse}>{t('ct.use')}</Button>}
    {!!m?.tools && <details><summary>{t('chat.mcp_tools', { count: m.tools })}</summary>
      {m.tool_names?.map(name => <div className="mono small" key={name}>{name}</div>)}
    </details>}
    <p className="chat-note">{t('chat.codex_config_note')}</p>
  </>;
}

// Installation, the upstream app grant and MCP login are independent states.
function PluginAccess({ id, tool, pick, onUse }) {
  const { t } = useTranslation();
  const refresh = useRef(false);
  const [apps, error, load, loading] = useLoad(() => api.get(path(id, 'codex-apps') +
    `?plugin=${encodeURIComponent(tool.id)}&refresh=${refresh.current}`), [id, tool.id]);
  const reload = () => { refresh.current = true; load(); };
  const [servers, serverError, recheck, checking] = useLoad(() => api.get(path(id, 'codex-mcp')), [id]);
  const required = tool.required ?? [];
  const related = apps?.items ?? [];
  const pending = required.filter(a => !related.some(x => x.id === a.id));
  const mcp = (servers?.items ?? []).filter(x => x.plugin === tool.id);
  const blocked = error || serverError || pending.length || related.some(a => !a.accessible || a.enabled === false) || mcp.some(m => needsLogin(m) || m.status === 'failed' || m.status === 'disabled');
  return <>
    <div className="ct-line"><b>{t('ct.grants')}</b><Button variant="plain" busy={loading || checking} onClick={() => { reload(); recheck(); }}>{t('ct.check')}</Button></div>
    {error && <Retry error={error} reload={reload} />}
    {serverError && <Retry error={serverError} reload={recheck} />}
    {[...pending, ...related].map(a => {
      const href = authLink(a.url ?? a.installUrl ?? required.find(x => x.id === a.id)?.installUrl);
      return <div key={a.id} className="ct-grant">
        <b>{a.name} · {t(a.accessible && a.enabled !== false ? 'ct.available' : 'ct.verify')}</b>
        {href && <a href={href} rel="noopener noreferrer" target="_blank">{t('ct.authorize', { host: new URL(href).hostname })} <ExternalLink size={13} /></a>}
      </div>;
    })}
    {mcp.map(m => <Button key={m.name} variant="secondary" onClick={() => pick({ ...m, kind: 'connections' })}>{m.name} · {needsLogin(m) ? t('chat.mcp_login') : t('ct.check')}</Button>)}
    <p className="chat-note">{t(blocked ? 'ct.authHelp' : 'ct.useHint')}</p>
    <Button disabled={!!blocked || loading || checking} onClick={onUse}>{t('ct.use')}</Button>
  </>;
}

function ToolDetail({ id, tool, pick, onUse, busy, run, refresh, back }) {
  const { t } = useTranslation();
  const confirm = useConfirm();
  const skill = tool.kind === 'skills', market = tool.kind === 'market';
  const Icon = icons[tool.kind];
  const update = async op => {
    if (op === 'uninstall' && !await confirm({ title: t('chat.plugin_uninstall_q', {name: tool.name}), body: t('ct.uninstallNote'), confirm: t('chat.plugin_uninstall'), danger: true })) return;
    const result = await run(op, skill ? { path: tool.path, enabled: op === 'enable' } : { op, name: tool.id }, skill);
    if (!result) return;
    refresh();
    if (op === 'uninstall') return back();
    pick({ ...tool, kind: skill ? 'skills' : 'plugins', enabled: op !== 'disable', required: result.result?.appsNeedingAuth ?? tool.required }, true);
  };
  return <div className="stack ct-detail">
    <div className="ct-title"><span className="ct-icon"><Icon size={20} /></span><b>{tool.name || tool.id}</b></div>
    <small className="muted">{[tool.market, tool.version, tool.scope].filter(Boolean).join(' · ')}</small>
    {tool.description && <p>{tool.description}</p>}
    {tool.kind === 'connections' ? <Connection {...{ id, tool, refresh, onUse }} /> : market ? <>
      <code>{tool.id}</code>
      <Note>{t('ct.installNote')}</Note>
      <Button busy={busy === 'install'} disabled={!!busy || tool.available === false} onClick={() => update('install')}>{t('ct.install')}</Button>
    </> : <>
      {tool.scope !== 'team' && <div className="ct-line">
        <b>{t(tool.enabled === false ? 'ct.off' : 'ct.on')}</b>
        <Button variant="secondary" busy={busy === 'disable' || busy === 'enable'} disabled={!!busy} onClick={() => update(tool.enabled === false ? 'enable' : 'disable')}>{t(tool.enabled === false ? 'chat.mcp_enable' : 'chat.mcp_disable')}</Button>
      </div>}
      {skill ? <>
        <Button onClick={onUse} disabled={!!busy || tool.enabled === false}>{t('ct.use')}</Button>
        <SkillSource {...{ id, tool }} changed={refresh} />
      </> : <>
        {tool.enabled !== false && <PluginAccess {...{ id, tool, pick, onUse }} />}
        <Button disabled={!!busy} variant="ghost" busy={busy === 'uninstall'} onClick={() => update('uninstall')}>{t('chat.plugin_uninstall')}</Button>
      </>}
    </>}
  </div>;
}

export function CodexTools({ id, initial, onClose, onUse }) {
  const { t } = useTranslation();
  const [tab, setTab] = useState(initial.tab ?? 'all');
  const [query, setQuery] = useState(initial.query ?? '');
  const [trail, setTrail] = useState([]);
  const [manage, setManage] = useState(false);
  const [busy, setBusy] = useState('');
  const [error, setError] = useState(null);
  const [revision, refresh] = useState(0);
  const lock = useRef(false);
  const tool = trail.at(-1);
  const back = () => { setTrail(s => s.slice(0, -1)); setError(null); };
  const pick = (x, replace = false) => { setError(null); setTrail(s => [...(replace ? s.slice(0, -1) : s), x]); };
  useLayer(true, onClose);
  useLayer(touchUi, () => { if (!lock.current) back(); }, { depth: trail.length, retain: Boolean(busy) });
  const run = async (key, body, skill = false) => {
    if (lock.current) return;
    lock.current = true;
    setBusy(key);
    setError(null);
    try {
      return await api.post(path(id, skill ? 'codex-skills' : 'plugins'), body);
    } catch (e) { setError(e); }
    finally { lock.current = false; setBusy(''); }
  };
  return <Drawer open onClose={onClose} title={t('ct.title')}>
    <div className="ct">
      {tool && <Button variant="plain" icon={ArrowLeft} onClick={back} disabled={!!busy}>{t('ct.back')}</Button>}
      {error && <ErrorNote error={error} />}
      {tool ? <ToolDetail key={tool.kind + (tool.id ?? tool.name)} {...{ id, tool, pick, run, busy, back }}
        refresh={() => refresh(x => x + 1)} onUse={() => onUse(tool)} /> : <>
        <label className="ct-search"><Search size={16} /><input type="search" value={query} onChange={e => setQuery(e.target.value)} placeholder={t('ct.search')} aria-label={t('ct.search')} /></label>
        <div className="ct-tabs" role="group" aria-label={t('ct.title')}>{tabs.map(k => <button type="button" key={k} aria-pressed={tab === k} onClick={() => { setTab(k); setError(null); }}>{t(`ct.${k}`)}</button>)}</div>
        {(tab === 'all' ? tabs.slice(1, 4) : [tab]).map(kind =>
          <ToolList key={kind + revision} {...{ id, kind, query, pick, busy, marketOp: run }} onManage={() => setManage(true)} />)}
        {tab === 'all' && <Button block variant="secondary" onClick={() => setTab('market')}>{t('chat.plugins_browse')}</Button>}
      </>}
    </div>
    {manage && <Modal open wide showClose title={t('skills.title')} onClose={() => setManage(false)}>
      <SkillsApi value={deviceApi(terminalDevice(id))}><SkillsSection bare initialTool="codex" instance={id} /></SkillsApi>
    </Modal>}
  </Drawer>;
}

// Scope the draft and the saved text to this browser tab, device and thread.
// Never carry a rule over to another instance or a resumed conversation.
export function useChatRules(id, session) {
  const [state, setState] = useState(null);
  const key = JSON.stringify([terminalDevice(id), id, session]);
  const current = state?.key === key ? state : { saved: '', draft: '' };
  return [current, patch => setState({ ...current, key, ...patch })];
}

export function RuleEditor({ rules, update, onClose }) {
  const { t } = useTranslation();
  return <Modal open showClose onClose={onClose} title={t('ct.rules')}>
    <p className="muted small">{t('ct.scope')}</p>
    <textarea className="chat-field ct-edit" aria-label={t('ct.rules')} value={rules.draft} onChange={e => update({ draft: e.target.value })} />
    <div className="modal-actions">
      <Button variant="ghost" onClick={() => { update({ draft: rules.saved }); onClose(); }}>{t('action.cancel')}</Button>
      <Button disabled={rules.draft === rules.saved} onClick={() => { update({ saved: rules.draft }); onClose(); }}>{t('action.save')}</Button>
    </div>
  </Modal>;
}
