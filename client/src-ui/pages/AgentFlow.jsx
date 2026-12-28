import { Bot, List, Waypoints } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { LaunchIcon } from '../shared/brands.jsx';
import './AgentFlow.css';

// The strip and the panel may have different sort orders. A new arrival
// should not recolor its siblings.
export function agentAccent(agent) {
  const key = agent.tool_use_id || agent.id || '';
  let tone = 0;
  for (let i = 0; i < key.length; i++) tone = (tone * 31 + key.charCodeAt(i)) % 3;
  return ['blue', 'violet', 'cyan'][tone];
}

// The threads are decorative. Each endpoint is an ordinary button with the
// same task and state as the list, including tasks without a transcript yet.
export function AgentHub({ provider, running }) {
  return (
    <span className="agent-hub" aria-hidden="true" data-live={running || undefined}>
      <i /><i /><i />
      {provider ? <LaunchIcon launch={provider} size={21} /> : <Bot size={15} />}
    </span>
  );
}

// Each SVG has the height of its own row. Equal grid tracks let the curves
// meet at the hub without reading layout on every task update.
function Thread({ offset = 0, rail = false }) {
  const y = 50 + offset * 100;
  const path = rail
    ? 'M0 -50 V12 Q0 50 100 50'
    : `M0 ${y} C58 ${y} 36 50 100 50`;
  return (
    <svg className="agent-thread" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
      <path d={path} className="agent-thread-halo" />
      <path d={path} />
      {!rail && <path d={`M0 ${y} C34 ${y + 14} 51 36 100 50`} className="agent-thread-fine" />}
      <path d={path} pathLength="1" className="agent-thread-light" />
      <path d={path} pathLength="1" className="agent-thread-return" />
    </svg>
  );
}

export function AgentConnection({ agent, state, provider }) {
  const { t } = useTranslation();
  return (
    <span className="agent-connection" data-state={state} data-accent={agentAccent(agent)}>
      <AgentHub provider={provider} running={state === 'running'} />
      <span>{t('chat.agent_parent')}</span>
      <Thread />
      <span className="agent-state-label">{t(`chat.state_${state}`, { defaultValue: state })}</span>
    </span>
  );
}

export function AgentViewSwitch({ compact, onChange }) {
  const { t } = useTranslation();
  const label = t(compact ? 'chat.agent_flow_view' : 'chat.agent_list_view');
  const Icon = compact ? Waypoints : List;
  return (
    <button className="agent-view-switch" type="button" onClick={() => onChange(!compact)} title={label} aria-label={label}>
      <Icon size={16} aria-hidden="true" />
    </button>
  );
}

export function AgentMap({ agents, provider, renderRow }) {
  const { t } = useTranslation();
  const live = agents.some(a => a.state === 'running');
  // Keep long sessions readable. A vertical spine bounds path length and
  // avoids drawing dozens of overlapping curves across earlier tasks.
  const rail = agents.length > 4;
  const middle = rail ? 0 : (agents.length - 1) / 2;
  return (
    <div className="agent-map" data-rail={rail || undefined} style={{ '--agent-count': agents.length }}>
      <div className="agent-source">
        <AgentHub provider={provider} running={live} />
        <span>{t('chat.agent_parent')}</span>
      </div>
      <ul className="chat-tasks agent-branches">
        {agents.map((a, index) => renderRow(
          a, <Thread offset={middle - index} rail={rail && index > 0} />,
        ))}
      </ul>
    </div>
  );
}
