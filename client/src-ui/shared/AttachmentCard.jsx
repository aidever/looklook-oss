import { useEffect, useId, useState } from 'react';
import { uploadSummary } from './chatUploads.js';
import { Check, ChevronDown, Paperclip, FileText, RotateCw, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { formatBytes } from './xfer.js';

function AttachmentCard({ item, onView, onRemove, onRetry }) {
  const { t } = useTranslation();
  const { name, size, state, sent, url, large } = item;
  const done = state === 'done';
  const failed = state === 'error';
  const selected = state === 'selected';
  const active = !done && !failed && !selected;
  const finalizing = state === 'uploading' && sent >= size;
  const pct = Math.min(99, Math.floor(100 * sent / Math.max(1, size)));
  const label = active ? t('files.cancel') : t(url ? 'chat.remove_image' : 'chat.remove_file');
  const status = item.localPath ? t('chat.local_ref') : selected ? (large ? t('chat.by_path') : '')
    : done ? t(large ? 'chat.path_ready' : 'chat.attach_ready')
    : failed ? t('chat.attach_failed')
    : state === 'queued' ? t('files.queued')
    : state === 'retrying' ? t('chat.attach_retrying')
    : finalizing ? t('chat.attach_finishing') : pct + '%';
  return (
    <div className="attachment-card" data-state={state} title={item.localPath || name}>
      {url ? (
        <button className="attachment-thumb" type="button" onClick={onView} aria-label={t('att.view') + ' ' + name}>
          <img src={url} alt="" />
        </button>
      ) : <FileText size={21} aria-hidden="true" />}
      <div className="attachment-info">
        <b className="ellipsis">{name}</b>
        <small>{!item.native && formatBytes(size)}{!item.native && status && <span aria-hidden="true">·</span>}
          {done && <Check size={13} aria-hidden="true" />}
          <span className="ellipsis">{status}</span>
        </small>
      </div>
      {failed && onRetry && (
        <button type="button" onClick={onRetry} title={t('files.retry')} aria-label={t('files.retry') + ' ' + name}><RotateCw size={16} /></button>
      )}
      {onRemove && (
        <button type="button" onClick={onRemove} title={label} aria-label={label + ' ' + name}><X size={16} /></button>
      )}
      {active && <progress aria-label={name} max={100} value={finalizing ? 100 : pct} aria-valuetext={status} />}
    </div>
  );
}

export function AttachmentList({ items, onView, onRemove, onRetry, onCancelAll, onRetryAll, lockedDone = false }) {
  const { t } = useTranslation();
  const listId = useId();
  const [open, setOpen] = useState(false);
  const grouped = items.length >= 3;
  const { total, done, failed, complete, pct } = uploadSummary(items);
  const selected = items[0]?.state === 'selected';
  const queued = items.filter((f) => f.state === 'queued').length;
  const active = !selected && !complete;
  useEffect(() => {
    if (!grouped || complete) setOpen(false);
  }, [grouped, complete]);

  const list = (
    <div className="chat-uploads" id={listId} hidden={grouped && !open}>
      {items.map((f) => (
        <AttachmentCard key={f.index ?? f.key} item={f} onView={() => onView(f)}
          onRemove={lockedDone && f.state === 'done' ? null : () => onRemove(f)}
          onRetry={onRetry && (() => onRetry(f))} />
      ))}
    </div>
  );
  if (!grouped) return list;
  const count = t('chat.batch_count', { n: items.length });
  const detail = items.every(f => f.localPath) ? t('chat.local_ref') : active ? t('chat.batch_done', { n: done }) : formatBytes(total);
  const cancelLabel = t(selected || complete ? 'chat.batch_remove' : 'chat.batch_cancel');
  return (
    <div className="attachment-group">
      <div className="attachment-summary">
        <button type="button" className="attachment-toggle" aria-expanded={open} aria-controls={listId}
          onClick={() => setOpen((v) => !v)}>
          {complete ? <Check size={17} /> : <Paperclip size={16} />}
          <b>{count}</b>
          <span className="attachment-detail">{detail}</span>
          {active && <strong>{pct}%</strong>}
          <ChevronDown size={16} className="attachment-chevron" />
        </button>
        {failed > 0 && (
          <button type="button" className="attachment-retry" onClick={onRetryAll} disabled={!onRetryAll}
            title={t('chat.batch_retry')} aria-label={t('chat.batch_retry')}>
            <RotateCw size={15} />{t('chat.batch_failed', { n: failed })}
          </button>
        )}
        {(!lockedDone || !complete) && (
          <button type="button" className="attachment-cancel" onClick={onCancelAll} title={cancelLabel} aria-label={cancelLabel}>
            <X size={16} />
          </button>
        )}
        {active && <progress aria-label={count} max={100} value={pct} />}
      </div>
      {list}
      {open && queued > 0 && (
        <div className="attachment-queued">{t('chat.batch_queued', { n: queued })}</div>
      )}
    </div>
  );
}
