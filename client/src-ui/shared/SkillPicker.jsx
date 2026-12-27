import { useEffect, useMemo, useRef, useState } from 'react';
import { Sparkles, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Modal } from './ui.jsx';
import { imeComposing } from './ime.js';
import { matchSkills, sameSkill, skillChoices, skillIssue, skillSelection, verifySkills } from './composerSkills.js';

export function useSkillPicker({ agent, commands, directory, selected, setSelected, area, text, disabled, client, commandPath, directoryPath }) {
  const { t } = useTranslation();
  const [edit, setEdit] = useState(null);
  const [query, setQuery] = useState('');
  const [index, setIndex] = useState(0);
  const selection = useRef(null);
  const list = useRef(null);
  const choices = useMemo(() => skillChoices(commands.items, directory.items, agent), [commands.items, directory.items, agent]);
  const failed = commands.failed || directory.failed;
  const pending = !commands.items || !directory.items;
  const issue = selected.length > 0 && pending ? (failed ? 'skill_retry' : 'skill_loading') : skillIssue(selected, choices, agent, text);
  const reload = () => {
    commands.reload();
    if (directory !== commands) directory.reload();
  };
  const status = { failed, reload, items: pending ? undefined : choices };
  const open = (i = -1) => {
    if (disabled) return;
    const el = area.current;
    selection.current = el && [el.selectionStart, el.selectionEnd, el.scrollTop];
    setQuery('');
    setIndex(0);
    setEdit(i < 0 && agent !== 'codex' && selected.length === 1 ? 0 : i);
    reload();
  };
  const close = () => {
    setEdit(null);
    const el = area.current;
    if (el && selection.current) {
      const [start, end, top] = selection.current;
      el.focus({ preventScroll: true });
      el.setSelectionRange(start, end);
      el.scrollTop = top;
    }
  };
  useEffect(() => { setEdit(null); }, [agent, commandPath, directoryPath, client.device]);
  const choose = (c, i = -1) => {
    if (disabled || !c) return;
    const next = selected.filter((x, n) => n !== i && x.name !== c.name);
    next.splice(i < 0 ? next.length : i, 0, skillSelection(c));
    setSelected(next);
    if (edit != null) close();
  };
  const results = edit == null ? [] : matchSkills(choices, agent, query.trim());
  useEffect(() => {
    list.current?.querySelector('[aria-selected=true]')?.scrollIntoView({ block: 'nearest' });
  }, [index, results.length]);
  const source = c => t(`chat.cmd_source_${c.source}`, { defaultValue: t('chat.skill_pick') });
  const retry = <button type="button" className="btn btn-plain" onClick={reload}>{t('chat.skill_retry')}</button>;
  const content = <>
    {selected.length > 0 && <div className="skill-refs">
      {selected.map((x, i) => <span key={x.identity} className="skill-ref" data-invalid={!pending && !choices.some(c => sameSkill(x, c))}>
        <button type="button" className="skill-change" disabled={disabled} onClick={() => open(i)} title={t('chat.skill_replace')}>
          <Sparkles size={13}/><span className="ellipsis">{x.name}</span><small>{source(x)}</small>
        </button>
        <button type="button" disabled={disabled} aria-label={t('chat.skill_remove', { name: x.name })} onClick={() => {
          setSelected(selected.filter((_, n) => n !== i));
          area.current?.focus();
        }}><X size={14}/></button>
      </span>)}
    </div>}
    {issue && <div className="skill-warning" role="status">{failed ? retry : t(`chat.${issue}`)}</div>}
    {edit != null && <Modal open showClose title={t(edit < 0 ? 'chat.skill_pick' : 'chat.skill_replace')} onClose={close} className="skill-picker">
      <input className="input" value={query} autoComplete="off" aria-label={t('chat.skill_search')} placeholder={t('chat.skill_search')}
        onChange={e => { setQuery(e.target.value); setIndex(0); }}
        onKeyDown={e => {
          if (imeComposing(e)) { e.stopPropagation(); return; }
          if (!['ArrowDown','ArrowUp','Enter'].includes(e.key)) return;
          e.preventDefault();
          e.stopPropagation();
          if (!results.length) return;
          if (e.key === 'Enter') choose(results[index] ?? results[0], edit);
          else setIndex((index + (e.key === 'ArrowDown' ? 1 : -1) + results.length) % results.length);
        }}/>
      {results.length ? <ul className="chat-slash" role="listbox" ref={list}>
        {results.map((c, n) => <li key={c.name}>
          <button type="button" role="option" aria-selected={n === index} onClick={() => choose(c, edit)}>
            <b>{c.name.slice(1)}</b><span className="badge">{source(c)}</span>
            <span className="chat-note">{c.description}</span>
          </button>
        </li>)}
      </ul> : <div role="status">{failed ? retry : t(pending ? 'chat.skill_loading' : 'chat.skill_none')}</div>}
    </Modal>}
  </>;
  const verify = async () => {
    if (issue) return false;
    try {
      if (await verifySkills(client, commandPath, directoryPath, agent, selected)) return true;
    } catch { /* Refresh below to show the current error and retry action. */ }
    reload();
    return false;
  };
  return { status, choices, open, choose, content, issue, verify, visible: edit != null };
}
