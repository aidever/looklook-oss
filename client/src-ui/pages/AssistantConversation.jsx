import { ChevronDown, ChevronUp, LoaderCircle, MessagesSquare, Reply, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { deviceApi, rememberTerminals } from '../shared/api.js';
import { acceptsReply, replyAnchor, replyKey, replyState } from '../shared/assistantReplies.js';
import { errorText } from '../shared/i18n.js';
import { Modal } from '../shared/ui.jsx';
import ErrorBoundary from '../shared/ErrorBoundary.jsx';
import ChatView from './ChatView.jsx';
import './AssistantConversation.css';

function replyLabel(t, state) {
  switch (state) {
    case 'working': return t('asst.reply.working');
    case 'waiting': return t('asst.reply.waiting');
    case 'new': return t('asst.reply.new');
    case 'resume': return t('asst.reply.resume');
    default: return t('asst.reply.start');
  }
}

function Original({ data }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const text = data.text || data.anchor.preview;
  const long = text.length > 120 || text.split('\n').length > 2;
  const action = t(expanded ? 'asst.reply.collapse' : 'asst.reply.original');
  return (
    <div className="asst-original" data-expanded={expanded || undefined}>
      <div>
        <small className="ellipsis">
          {t(data.anchor.role === 'user' ? 'asst.reply.mine' : 'asst.title')}
          {data.clipped && ' · ' + t('asst.reply.excerpt')}
          {data.profile && ' · ' + data.profile}
        </small>
        {text && <div className="asst-original-text">{text}</div>}
        {data.images > 0 && <small>{t('asst.reply.images', { count: data.images })}</small>}
      </div>
      {long && (
        <button type="button" className="btn btn-plain btn-icon" onClick={() => setExpanded(!expanded)} aria-expanded={expanded} aria-label={action} title={action}>
          {expanded ? <ChevronUp size={16} /> : <ChevronDown size={16} />}
        </button>
      )}
    </div>
  );
}

function ReplyBody({ request, device, touch, onRefresh }) {
  const { t } = useTranslation();
  const [data, setData] = useState(null);
  const [error, setError] = useState('');
  const [attempt, setAttempt] = useState(0);
  const refresh = useRef(onRefresh);
  refresh.current = onRefresh;
  useEffect(() => {
    let stale = false;
    setError('');
    deviceApi(device).post('/assistant/replies', request).then((d) => {
      if (stale) return;
      if (!acceptsReply(request, d)) {
        setError(t('asst.reply.stale'));
        return;
      }
      if (device) rememberTerminals(device, [{ id: d.id }]);
      setData(d);
      refresh.current();
    }, (e) => {
      if (!stale) setError(e.code === 'NOT_FOUND' ? t('asst.reply.stale') : errorText(t, e));
    });
    return () => { stale = true; };
  }, [attempt, request, device, t]);
  const shown = data ?? (request.anchor && request);
  return (
    <>
      {shown && <Original data={shown} />}
      {error ? (
        <div role="alert" className="asst-reply-status">
          <span>{error}</span>
          <button type="button" className="btn btn-plain" onClick={() => setAttempt((n) => n + 1)}>{t('asst.reply.retry')}</button>
        </div>
      ) : data ? (
        <div className="asst-reply-chat">
          <ErrorBoundary>
            <ChatView key={data.id} id={data.id} launch={data.launch} active touch={touch} embedded messageReply label={t('asst.title')}
              emptyView={<p className="chat-note">{t('asst.reply.hint')}</p>} />
          </ErrorBoundary>
        </div>
      ) : <div role="status" className="asst-reply-status"><LoaderCircle size={16} className="spin" />{t('asst.reply.opening')}</div>}
    </>
  );
}

function ReplyDialog({ fit, close, children }) {
  const { t } = useTranslation();
  const ref = useRef(null);
  useLayoutEffect(() => {
    const panel = ref.current.closest('[role="dialog"]');
    if (!fit) return undefined;
    const backdrop = panel.parentElement;
    backdrop.style.top = fit.top + 'px';
    backdrop.style.height = fit.height + 'px';
    return () => {
      backdrop.style.top = '';
      backdrop.style.height = '';
    };
  }, [fit]);
  // Esc in a running ChatView normally interrupts the model. In this
  // overlay it dismisses the reply and *never* cancels work.
  const key = (e) => {
    if (e.target.closest('[role="dialog"]') !== ref.current.closest('[role="dialog"]')) return;
    if (e.key === 'Escape' && e.nativeEvent.isComposing) {
      e.stopPropagation();
      return;
    }
    if (e.key === 'Escape' && e.target.closest('.chat-composer') && !e.currentTarget.querySelector('.chat-slash, .chat-pop')) {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
    if (e.key === 'Tab') {
      const focusable = [...ref.current.querySelectorAll('button:not([disabled]), textarea:not([disabled]), input:not([disabled]), a[href], [tabindex="0"]')]
        .filter((el) => el.getClientRects().length && !el.closest('[inert]'));
      const edge = e.shiftKey ? focusable[0] : focusable.at(-1);
      if (edge === document.activeElement) {
        e.preventDefault();
        (e.shiftKey ? focusable.at(-1) : focusable[0])?.focus({ preventScroll: true });
      }
    }
  };
  return (
    <Modal open title={t('asst.reply.list')} onClose={close} className="asst-reply-dialog">
      <div ref={ref} className="asst-reply-body" onKeyDownCapture={key}>
        <button type="button" className="btn btn-plain btn-icon asst-reply-close" aria-label={t('asst.reply.close')} title={t('asst.reply.close')} onClick={close}><X size={18} /></button>
        {children}
      </div>
    </Modal>
  );
}

export default function AssistantConversation({ device, replies, onRefresh, fit, ...chat }) {
  const { t } = useTranslation();
  const [request, setRequest] = useState(null);
  const button = useRef(null);
  const rows = useMemo(() => (replies ?? []).slice().sort((a, b) => b.updated - a.updated), [replies]);
  const byAnchor = useMemo(() => new Map(rows.map((x) => [replyKey(x), x])), [rows]);
  const open = (e, req) => {
    if (!request) button.current = e.currentTarget;
    setRequest({ parent: chat.id, ...req });
  };
  const close = () => {
    setRequest(null);
    onRefresh();
    const target = button.current;
    requestAnimationFrame(() => {
      if (target?.isConnected) target.focus({ preventScroll: true });
    });
  };
  const renderReply = (item, index, session) => {
    const anchor = replyAnchor(item, session);
    if (!anchor) return null;
    const existing = byAnchor.get(replyKey(anchor));
    const state = replyState(existing);
    const label = replyLabel(t, state);
    return (
      <button type="button" className="asst-reply-action" aria-label={label} title={label} data-state={state}
        onClick={(e) => open(e, existing ? { child: existing.id, anchor } : { index, anchor })}>
        {state === 'working' ? <LoaderCircle size={14} className="spin" /> : <Reply size={15} />}
        {existing && <span>{label}</span>}
      </button>
    );
  };
  const attention = rows.some((r) => ['new', 'waiting'].includes(replyState(r)));
  const menu = rows.length > 0 && (
    <button type="button" className="asst-reply-index" data-attn={attention || undefined}
      title={t('asst.reply.list')} aria-label={t('asst.reply.list')} onClick={(e) => open(e, { list: true })}>
      <MessagesSquare size={15} />{rows.length}
    </button>
  );
  return (
    <>
      <div inert={!!request} className="asst-primary-chat">
        <ChatView {...chat} active={!request} renderReply={Array.isArray(replies) ? renderReply : null} replyMenu={menu} />
      </div>
      {request && (
        <ReplyDialog fit={fit} close={close}>
          {request.list ? (
            <div className="asst-reply-list">
              {rows.map((r) => (
                <button type="button" key={r.id} onClick={(e) => open(e, { child: r.id, anchor: r })}>
                  <span className="ellipsis">{r.preview || t('asst.reply.original')}</span>
                  <small data-state={replyState(r)}>{replyLabel(t, replyState(r))}</small>
                </button>
              ))}
            </div>
          ) : <ReplyBody request={request} device={device} touch={chat.touch} onRefresh={onRefresh} />}
        </ReplyDialog>
      )}
    </>
  );
}
