import { ArrowUpRight, CalendarClock, ListChecks } from 'lucide-react';
import { createContext, memo, useContext } from 'react';
import { useTranslation } from 'react-i18next';

import Markdown from './Markdown.jsx';
import { assistantMarkdownParts, AUTOMATIONS_URL } from './translationView.js';
import { CopyButton } from './ui.jsx';

export const AutomationContext = createContext(new Map());

function AutomationCard({ id, task }) {
  const { t } = useTranslation();
  const Icon = id ? CalendarClock : ListChecks;
  const title = task?.title || t(id ? 'chat.codex_automation' : 'chat.codex_automations');
  return (
    <div className="chat-automation">
      <span className="chat-automation-icon"><Icon size={23} aria-hidden="true" /></span>
      <a href={task?.url ?? AUTOMATIONS_URL} target="_blank" rel="noopener noreferrer">
        <strong>{title}</strong>
        <span>{t(task?.url ? 'chat.automation_open' : 'chat.automation_list')} <ArrowUpRight size={16} aria-hidden="true" /></span>
      </a>
      {id && (
        <div className="chat-automation-id" title={id}>
          <CopyButton text={id} variant="plain" label={t('chat.automation_copy')} />
        </div>
      )}
    </div>
  );
}

export default memo(function AssistantMarkdown({ text, streaming = false, ...props }) {
  const { t } = useTranslation();
  const links = useContext(AutomationContext);
  const parts = assistantMarkdownParts(text, t, streaming, links);
  return parts.map((part, i) => typeof part === 'string'
    ? <Markdown key={i} text={part} streaming={streaming} {...props} />
    : <AutomationCard key={i} {...part} />);
});
