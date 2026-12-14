import { CircleHelp, ClipboardList, Compass, ListChecks, ScanSearch, Search, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { sendToChat } from '../shared/chatInsert.js';
import './AssistantDesk.css';

const icons = { brief: ClipboardList, review: ScanSearch, recall: Search, plan: Compass, waiting: CircleHelp, verify: ListChecks };

function suggestions({ waiting, review, done }) {
  return [
    waiting.length ? 'waiting' : 'brief',
    review.length ? 'review' : done.length ? 'verify' : 'plan',
    'recall',
  ];
}

function draft(t, key, groups) {
  const related = key === 'verify' ? groups.done : groups[key];
  const ids = related?.slice(0, 5).map(x => `[${x.session}]`).join(' ');
  return [t(`asst.desk.${key}Prompt`), ids].filter(Boolean).join(' ');
}

export function AssistantShortcuts({ id, groups }) {
  const { t } = useTranslation();
  return (
    <div className="asst-shortcuts">
      {suggestions(groups).map(key => {
        const Icon = icons[key];
        return (
          <button type="button" key={key} title={t(`asst.desk.${key}Hint`)} onClick={() => sendToChat(id, draft(t, key, groups))}>
            <Icon size={14} aria-hidden="true" />{t(`asst.desk.${key}`)}
          </button>
        );
      })}
    </div>
  );
}

export function ActivitySearch({ query, onQuery, onBrief, review }) {
  const { t } = useTranslation();
  const action = review ? 'review' : 'brief';
  const Icon = icons[action];
  return (
    <div className="asst-find">
      <label>
        <Search size={16} aria-hidden="true" />
        <input aria-label={t('asst.desk.search')} value={query} onChange={e => onQuery(e.target.value)} placeholder={t('asst.desk.search')}
          onKeyDown={e => { if (e.key === 'Escape' && !e.nativeEvent.isComposing) onQuery(''); }} />
      </label>
      {query && <button type="button" onClick={() => onQuery('')} aria-label={t('asst.desk.clear')}><X size={16} /></button>}
      <button type="button" className="asst-digest" onClick={() => onBrief(t(`asst.desk.${action}Prompt`))} title={t('asst.desk.edit')}>
        <Icon size={15} aria-hidden="true" />{t(`asst.desk.${action}`)}
      </button>
    </div>
  );
}
