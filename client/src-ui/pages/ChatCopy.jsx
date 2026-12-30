import Select from '../shared/Select.jsx';
import { Copy } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { copyText, messageText } from '../shared/chatCopy.js';
import { localizedItems } from '../shared/translationView.js';
import { useTranslator } from '../shared/translator.js';
import { CopyButton, Modal, useToast } from '../shared/ui.jsx';

function LanguageChoice({ mode, onChange }) {
  const { t } = useTranslation();
  return (
    <label className="inline small" style={{ gap: 8, marginBottom: 8 }}>
      {t('tasks.preview')}
      <Select className="input" style={{ width: 'auto' }} value={mode} onChange={e => onChange(e.target.value)}>
        {['translated', 'bilingual', 'original'].map(m => <option key={m} value={m}>{t(`translator.mode_${m}`)}</option>)}
      </Select>
    </label>
  );
}

export function useExportItems(items) {
  const { t } = useTranslation();
  const tr = useTranslator();
  const [choice, setChoice] = useState(null);
  const mode = choice ?? tr?.displayMode ?? 'translated';
  const output = useMemo(() => localizedItems(items, tr, mode, t), [items, tr, mode, t]);
  return { output, selector: tr?.enabled && <LanguageChoice mode={mode} onChange={setChoice} /> };
}

export function ExportPreview({ render }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return (
    <details className="small" onToggle={e => setOpen(e.currentTarget.open)}>
      <summary style={{ cursor: 'pointer' }}>{t('tasks.preview')} · Markdown</summary>
      {open && <pre style={{ maxHeight: '25vh', overflow: 'auto', whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', userSelect: 'text' }}>{render()}</pre>}
    </details>
  );
}

// 只在有两个版本时多一步确认。复制选择不改变聊天显示、编辑和填回的内容。
export function useMessageCopy(item, fallback) {
  const { t } = useTranslation();
  const toast = useToast();
  const tr = useTranslator();
  const [mode, setMode] = useState(null);
  const canLocalize = tr?.enabled && (item?.k === 'assistant' || item?.k === 'user');
  const original = item?.blocks || canLocalize ? messageText(item, tr, 'original', t) : fallback;
  const translated = canLocalize ? messageText(item, tr, 'translated', t) : original;
  const hasChoice = original !== translated;
  const text = mode === 'bilingual' && hasChoice ? messageText(item, tr, mode, t) : mode === 'translated' ? translated : original;
  const copy = async () => {
    if (hasChoice) setMode(tr.displayMode || 'translated');
    else if (await copyText(text)) toast(t('action.copied'));
    else toast(t('chat.sel_copy_failed'), 'error');
  };
  const button = hasChoice ? (
    <button type="button" className="btn btn-plain btn-icon" onClick={copy} aria-label={t('action.copy')} aria-haspopup="dialog">
      <Copy size={15} />
    </button>
  ) : <CopyButton text={text} label={false} variant="plain" />;
  const dialog = mode && hasChoice && (
    <Modal open onClose={() => setMode(null)} title={t('chat.copy_all')} className="chat-select">
      <LanguageChoice mode={mode} onChange={setMode} />
      <div className="chat-select-text">{text}</div>
      <div className="modal-actions">
        <CopyButton key={mode} text={text} variant="primary" />
        <button type="button" className="btn btn-ghost" onClick={() => setMode(null)}>{t('action.close')}</button>
      </div>
    </Modal>
  );
  return { button, copy, dialog, hasChoice };
}
