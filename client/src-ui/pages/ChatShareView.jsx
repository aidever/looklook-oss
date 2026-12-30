// 公开只读“实时围观”会话页（/s/chat/{token}）：免登录、免访问码，通过 SSE 实时同步最新对话进展。
import { ArrowUp, Eye, LoaderCircle, MessageSquare, RefreshCw, Wrench } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import AssistantMarkdown from '../shared/AssistantMarkdown.jsx';
import { Spinner } from '../shared/ui.jsx';
import './DocsView.css';

function mergeItems(prev, start, incoming) {
  if (!Array.isArray(incoming) || incoming.length === 0) return prev;
  const byKey = new Map(prev.map((x) => [x.key, x]));
  for (const it of incoming) {
    if (it && it.key) byKey.set(it.key, it);
  }
  const next = Array.from(byKey.values());
  // 保持后端给出的相对顺序：如果 prev 为空或 start 覆盖，直接按 incoming 顺序补齐
  if (prev.length === 0) return incoming;
  const order = new Map();
  prev.forEach((x, idx) => order.set(x.key, idx));
  let tail = prev.length;
  for (const it of incoming) {
    if (it?.key && !order.has(it.key)) {
      order.set(it.key, tail++);
    }
  }
  next.sort((a, b) => (order.get(a.key) ?? 0) - (order.get(b.key) ?? 0));
  return next;
}

function PublicItem({ item, token }) {
  const { t } = useTranslation();
  if (!item) return null;

  if (item.kind === 'user') {
    const imgs = Number(item.images || 0);
    return (
      <div className="chatshare-msg is-user">
        <div className="chatshare-role">{t('chat.export_me')}</div>
        <div className="chatshare-bubble">
          {item.text && <div className="chatshare-user-text">{item.text}</div>}
          {imgs > 0 && (
            <div className="chatshare-imgs">
              {Array.from({ length: imgs }, (_, i) => (
                <img
                  key={i}
                  src={`/api/chat/public/${encodeURIComponent(token)}/image?key=${encodeURIComponent(item.key)}&n=${i}`}
                  alt=""
                  loading="lazy"
                />
              ))}
            </div>
          )}
        </div>
      </div>
    );
  }

  if (item.kind === 'assistant' || item.kind === 'text') {
    const text = (item.text || '').trim();
    if (!text) return null;
    return (
      <div className="chatshare-msg is-ai">
        <div className="chatshare-bubble">
          <AssistantMarkdown text={text} />
        </div>
      </div>
    );
  }

  if (item.kind === 'tool' || item.kind === 'bash' || item.kind === 'subagent') {
    const label = item.title || item.name || item.tool || item.kind;
    const summary = item.summary || item.command || item.detail || '';
    return (
      <details className="chatshare-tool">
        <summary>
          <Wrench size={13} aria-hidden="true" />
          <span className="chatshare-tool-name">{label}</span>
          {summary && <span className="muted ellipsis">{summary}</span>}
        </summary>
        {(item.input || item.output || item.text) && (
          <pre className="chatshare-tool-pre">{item.output || item.text || (typeof item.input === 'string' ? item.input : JSON.stringify(item.input, null, 2))}</pre>
        )}
      </details>
    );
  }

  if (item.kind === 'event' && item.text) {
    return <div className="chatshare-event small muted">{item.text}</div>;
  }

  return null;
}

export default function ChatShareView({ token }) {
  const { t } = useTranslation();
  const [state, setState] = useState({
    loading: true,
    error: null,
    share: null,
    status: null,
    items: [],
    start: 0,
    liveConnected: false,
  });
  const [loadingOlder, setLoadingOlder] = useState(false);
  const bottomRef = useRef(null);

  const loadSnapshot = useCallback(async () => {
    if (!token) return;
    try {
      const resp = await fetch(`/api/chat/public/${encodeURIComponent(token)}`, { cache: 'no-store' });
      if (!resp.ok) {
        setState((s) => ({ ...s, loading: false, error: resp.status === 404 ? 'not_found' : 'failed', liveConnected: false }));
        return;
      }
      const data = await resp.json();
      const snap = data.snapshot || {};
      const title = data.share?.title || snap.title || t('share.untitled');
      document.title = `${title} · Looklook`;
      setState((s) => ({
        ...s,
        loading: false,
        error: null,
        share: data.share || null,
        status: snap.status || null,
        items: Array.isArray(snap.items) ? snap.items : [],
        start: Number(snap.start || 0),
      }));
    } catch {
      setState((s) => ({ ...s, loading: false, error: 'failed', liveConnected: false }));
    }
  }, [token, t]);

  useEffect(() => {
    loadSnapshot();
  }, [loadSnapshot]);

  // 建立 SSE 实时围观连接
  useEffect(() => {
    if (!token || state.error === 'not_found') return undefined;
    const es = new EventSource(`/api/chat/public/${encodeURIComponent(token)}/events`);
    es.onopen = () => setState((s) => ({ ...s, liveConnected: true }));
    es.onerror = () => setState((s) => ({ ...s, liveConnected: false }));

    es.addEventListener('snapshot', (e) => {
      try {
        const snap = JSON.parse(e.data);
        setState((s) => ({
          ...s,
          loading: false,
          error: null,
          status: snap.status || s.status,
          items: Array.isArray(snap.items) ? snap.items : s.items,
          start: Number(snap.start ?? s.start),
          liveConnected: true,
        }));
      } catch {}
    });

    es.addEventListener('status', (e) => {
      try {
        const st = JSON.parse(e.data);
        setState((s) => ({ ...s, status: { ...(s.status || {}), ...st } }));
      } catch {}
    });

    es.addEventListener('items', (e) => {
      try {
        const msg = JSON.parse(e.data);
        setState((s) => ({ ...s, items: mergeItems(s.items, msg.start, msg.items) }));
      } catch {}
    });

    es.addEventListener('reset', () => {
      loadSnapshot();
    });

    es.addEventListener('revoked', () => {
      es.close();
      setState((s) => ({ ...s, error: 'not_found', liveConnected: false }));
    });

    return () => {
      es.close();
    };
  }, [token, state.error, loadSnapshot]);

  const loadOlder = async () => {
    if (loadingOlder || state.start <= 0) return;
    setLoadingOlder(true);
    try {
      const resp = await fetch(`/api/chat/public/${encodeURIComponent(token)}/history?before=${state.start}`, { cache: 'no-store' });
      if (resp.ok) {
        const data = await resp.json();
        const older = Array.isArray(data.items) ? data.items : [];
        setState((s) => {
          const seen = new Set(older.map((x) => x.key));
          return {
            ...s,
            start: Number(data.start ?? 0),
            items: [...older, ...s.items.filter((x) => !seen.has(x.key))],
          };
        });
      }
    } finally {
      setLoadingOlder(false);
    }
  };

  if (state.loading && !state.share) {
    return (
      <div className="docshare-page">
        <div className="docs-empty">
          <Spinner size={24} />
        </div>
      </div>
    );
  }

  if (state.error || !state.share) {
    return (
      <div className="docshare-page">
        <div className="docs-empty">
          <MessageSquare size={34} aria-hidden="true" />
          <h2>{t('share.public_not_found_title')}</h2>
          <p>{t('share.public_not_found_body')}</p>
        </div>
      </div>
    );
  }

  const running = state.status?.phase === 'running';
  const title = state.share.title || t('share.untitled');

  return (
    <div className="docshare-page">
      <div className="docshare-card chatshare-card">
        <header className="docshare-head">
          <div>
            <h1 style={{ marginBottom: 6 }}>{title}</h1>
            <div className="inline small muted" style={{ flexWrap: 'wrap', gap: 8 }}>
              <span className="docshare-badge">
                <Eye size={13} aria-hidden="true" />
                {t('share.public_live_badge')}
              </span>
              {state.share.agent && <span className="mono">{state.share.agent}</span>}
              <span className={`chatshare-live-dot ${running ? 'is-running' : state.liveConnected ? 'is-ok' : ''}`}>
                {running ? t('share.public_running') : state.liveConnected ? t('share.public_connected') : t('share.public_reconnecting')}
              </span>
            </div>
          </div>
          <button type="button" className="btn btn-ghost btn-sm" onClick={loadSnapshot}>
            <RefreshCw size={14} aria-hidden="true" />
            {t('action.refresh')}
          </button>
        </header>

        <main className="chatshare-body">
          {state.start > 0 && (
            <div className="chatshare-older">
              <button type="button" className="btn btn-ghost btn-sm" onClick={loadOlder} disabled={loadingOlder}>
                {loadingOlder ? <LoaderCircle size={13} className="spin" aria-hidden="true" /> : <ArrowUp size={13} aria-hidden="true" />}
                {t('share.load_older')}
              </button>
            </div>
          )}
          {state.items.length === 0 ? (
            <p className="muted small" style={{ textAlign: 'center', padding: '32px 0' }}>
              {t('share.public_empty')}
            </p>
          ) : (
            state.items.map((item) => <PublicItem key={item.key} item={item} token={token} />)
          )}
          <div ref={bottomRef} />
        </main>
      </div>
    </div>
  );
}
