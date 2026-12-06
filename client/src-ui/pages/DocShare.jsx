// 实时只读文档分享页（/s/doc/{token}）：免登录访问，每次拉取磁盘上的最新文档，支持 Markdown + Mermaid 渲染。
import { Eye, FileText, RefreshCw } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import Markdown from '../shared/Markdown.jsx';
import { formatTime } from '../shared/time.js';
import { Spinner } from '../shared/ui.jsx';
import './DocsView.css';

export default function DocShare({ token }) {
  const { t } = useTranslation();
  const [state, setState] = useState({ loading: true, error: null, doc: null });

  const load = useCallback(async () => {
    if (!token) return;
    setState((s) => ({ ...s, loading: true, error: null }));
    try {
      const resp = await fetch(`/api/docs/public/${encodeURIComponent(token)}`, { cache: 'no-store' });
      if (!resp.ok) {
        setState({ loading: false, error: resp.status === 404 ? 'not_found' : 'failed', doc: null });
        return;
      }
      const data = await resp.json();
      setState({ loading: false, error: null, doc: data });
      if (data?.title) document.title = `${data.title} · Looklook`;
    } catch {
      setState({ loading: false, error: 'failed', doc: null });
    }
  }, [token]);

  useEffect(() => {
    load();
  }, [load]);

  if (state.loading && !state.doc) {
    return (
      <div className="docshare-page">
        <div className="docs-empty">
          <Spinner size={24} />
        </div>
      </div>
    );
  }

  if (state.error || !state.doc) {
    return (
      <div className="docshare-page">
        <div className="docs-empty">
          <FileText size={34} aria-hidden="true" />
          <h2>{t('docs_view.share_not_found_title')}</h2>
          <p>{t('docs_view.share_not_found_body')}</p>
        </div>
      </div>
    );
  }

  const { doc } = state;
  return (
    <div className="docshare-page">
      <div className="docshare-card">
        <header className="docshare-head">
          <div>
            <h1 style={{ marginBottom: 6 }}>{doc.title}</h1>
            <div className="inline small muted">
              <span className="docshare-badge">
                <Eye size={13} aria-hidden="true" />
                {t('docs_view.share_live_badge')}
              </span>
              <span className="mono">{doc.rel_path}</span>
              {doc.mtime_ms > 0 && <span>{t('docs_view.share_updated', { time: formatTime(doc.mtime_ms) })}</span>}
            </div>
          </div>
          <button type="button" className="btn btn-ghost btn-sm" onClick={load} disabled={state.loading}>
            <RefreshCw size={14} className={state.loading ? 'spin' : undefined} aria-hidden="true" />
            {t('action.refresh')}
          </button>
        </header>
        <main className="docshare-body">
          <Markdown text={doc.content ?? ''} />
        </main>
      </div>
    </div>
  );
}
