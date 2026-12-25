import { useMemo, useState } from 'react';
import { Check, ChevronDown } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Modal } from '../shared/ui.jsx';
import { languageIndex, searchLanguages } from '../shared/translatorLanguages.js';

export function TranslatorLanguage({ label, value, onChange, auto, data, langLabel, isZh }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const index = useMemo(() => open ? languageIndex(data.languages, data.regions || {}) : [], [open, data]);
  const matches = useMemo(() => searchLanguages(index, query), [index, query]);
  const choose = code => {
    setOpen(false);
    if (code !== value) onChange(code);
  };
  const showAuto = auto && !query.trim();
  return <>
    <button type="button" className="btn tr-language" aria-haspopup="dialog" aria-expanded={open}
      aria-label={label} onClick={() => { setQuery(''); setOpen(true); }}>
      {value === 'auto' ? auto : langLabel(value)} <ChevronDown size={15} />
    </button>
    <Modal open={open} showClose title={label} onClose={() => setOpen(false)}>
      <input type="search" className="input" autoFocus placeholder={t('translator.search')}
        aria-label={t('translator.search')} value={query} onChange={e => setQuery(e.target.value)}
        onKeyDown={e => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === 'Enter' && matches.length && query.trim()) choose(matches[0].code);
          if (e.key === 'ArrowDown') e.currentTarget.nextElementSibling?.querySelector('button')?.focus();
        }} />
      <div className="tr-choices" key={query} onKeyDown={e => {
        if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
          e.preventDefault();
          (e.key === 'ArrowDown' ? e.target.nextElementSibling : e.target.previousElementSibling || e.currentTarget.previousElementSibling)?.focus();
        }
      }}>
        {showAuto && <button type="button" aria-pressed={value === 'auto'} onClick={() => choose('auto')}>{auto}</button>}
        {!matches.length && <p className="muted">{t('translator.no_match')}</p>}
        {matches.map(l => {
          const places = l.places.map(r => isZh ? r.zh : r.en).join(isZh ? '、' : ', ') || t('translator.international');
          return (
            <button type="button" key={l.code} aria-pressed={value === l.code} onClick={() => choose(l.code)}>
              {value === l.code && <Check size={14} />} {l.zh_name} · {l.en_name} ({l.code})
              <small title={places}>{places}</small>
            </button>
          );
        })}
      </div>
    </Modal>
  </>;
}
