import { ArrowRight, Code2, FileDiff, FolderOpen, History, Package, Search, Sparkles, Wrench } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { codexWorkspaceState, projectLabel } from '../shared/codexWorkspace.js';

const STARTERS = [['build', Code2], ['fix', Wrench], ['review', FileDiff], ['explore', Search]];

export function CodexWelcome({ id, disabled }) {
  const { t } = useTranslation();
  return (
    <div className="codex-welcome">
      <span className="codex-welcome-eyebrow"><Sparkles size={15} aria-hidden="true" />{t('chat.workspace.eyebrow')}</span>
      <h2>{t('chat.workspace.welcome')}</h2>
      <p>{t('chat.workspace.intro')}</p>
      <div className="codex-starter-grid">
        {STARTERS.map(([key, Icon]) => (
          <button type="button" key={key} className="codex-starter" disabled={disabled} onClick={() => window.dispatchEvent(new CustomEvent(`ll-chat-insert:${id}`, { detail: t(`chat.workspace.starters.${key}.prompt`) }))}>
            <Icon size={19} aria-hidden="true" />
            <span><strong>{t(`chat.workspace.starters.${key}.title`)}</strong><span>{t(`chat.workspace.starters.${key}.description`)}</span></span>
            <ArrowRight size={16} aria-hidden="true" />
          </button>
        ))}
      </div>
      <p className="codex-welcome-hint">{t('chat.workspace.template_hint')}</p>
    </div>
  );
}

// Reuse the existing side panels: these controls never start a model turn.
export function CodexWorkspaceBar({ cwd, status, offline, online, side, onSide, onFind, resources = 0, activity, since, onLatest, following = false, panel }) {
  const { t } = useTranslation();
  const state = codexWorkspaceState(status, { offline, online });
  const showActivity = state === 'running' && !following;
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!showActivity) return undefined;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [showActivity]);
  const seconds = since ? Math.max(0, Math.floor((now - since) / 1000)) : 0;
  return (
    <header className="codex-workspace">
      <div className="codex-workspace-context">
        <FolderOpen size={16} aria-hidden="true" />
        <span className="codex-project" title={cwd || undefined}>{projectLabel(cwd) || t('chat.workspace.project')}</span>
        <span className="codex-session-state" data-state={state}><i aria-hidden="true" />{t(`chat.workspace.state.${state}`)}</span>
        {panel}
      </div>
      <nav className="codex-workspace-actions" aria-label={t('chat.workspace.navigation')}>
        {[[FileDiff, 'changes'], [Package, 'resources'], [History, 'outline']].map(([Icon, key]) => (
          <button type="button" key={key} aria-pressed={side === key} onClick={() => onSide(side === key ? null : key)}>
            <Icon size={15} aria-hidden="true" /><span>{t(`chat.workspace.${key}`)}</span>
            {key === 'resources' && resources > 0 && <span className="codex-resource-count">{resources}</span>}
          </button>
        ))}
        <button type="button" onClick={onFind} aria-label={t('chat.workspace.search')} title={t('chat.workspace.search')}><Search size={16} aria-hidden="true" /></button>
      </nav>
      {showActivity && (
        <div className="codex-current-activity">
          <span className="ellipsis" title={activity?.title || activity?.detail || undefined}>{activity?.text || t('chat.working', { agent: 'Codex' })}{activity?.detail ? ` · ${activity.detail}` : ''}</span>
          <span className="codex-elapsed">{Math.floor(seconds / 60)}:{String(seconds % 60).padStart(2, '0')}</span>
          <button type="button" onClick={onLatest}>{t('chat.workspace.follow')}<ArrowRight size={13} aria-hidden="true" /></button>
        </div>
      )}
    </header>
  );
}
