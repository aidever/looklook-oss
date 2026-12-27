import { ExternalLink } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { consoleHost } from '../../src-ui/shared/consoleHost.js';
import { spaceApi } from '../../src-ui/shared/spaceApi.js';
import { Button, Modal, Note, Spinner } from '../../src-ui/shared/ui.jsx';
import HtmlViewport from '../../src-ui/files/HtmlViewport.jsx';

// A team upload can come from another person. Keep markup out of the host
// document. This view has no script execution, navigation or form submission.
const header = '<!doctype html><meta charset="UTF-8"><meta http-equiv="Content-Security-Policy" content="' +
  "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; form-action 'none'; base-uri 'none'; worker-src 'none'\">";

async function staticDocument(html) {
  const { default: purifier } = await import('dompurify');
  const root = purifier.sanitize(html, {
    RETURN_DOM: true,
    WHOLE_DOCUMENT: true,
    USE_PROFILES: { html: true, svg: true },
    FORBID_TAGS: ['base', 'meta', 'link', 'template', 'iframe', 'form', 'script', 'object', 'embed', 'audio', 'video', 'foreignObject'],
    FORBID_ATTR: ['href', 'xlink:href', 'srcdoc', 'srcset', 'target', 'ping', 'autofocus', 'action', 'formaction', 'contenteditable'],
  });
  for (const element of root.querySelectorAll('[src]')) {
    if (!/^data:image\/(?:png|jpe?g|gif|webp|avif);base64,/i.test(element.getAttribute('src'))) element.removeAttribute('src');
  }
  for (const field of root.querySelectorAll('input,textarea,button,select')) field.disabled = true;
  return header + root.outerHTML;
}

export function ArtifactPreview({ org, item, close, reload }) {
  const { t } = useTranslation();
  const [content, setContent] = useState(null);
  const [error, setError] = useState('');
  const body = useRef(null);
  const { id, version, number, title, link } = item;
  useLayoutEffect(() => {
    const dismiss = () => close();
    document.addEventListener('ll-cover', dismiss);
    window.addEventListener('ll-next-viewer', dismiss);
    body.current?.closest('[role=dialog]')?.querySelector('.modal-head button')?.focus();
    return () => {
      document.removeEventListener('ll-cover', dismiss);
      window.removeEventListener('ll-next-viewer', dismiss);
    };
  }, [close]);
  useEffect(() => {
    const controller = new AbortController();
    const lease = consoleHost.mutationLease();
    const current = () => !controller.signal.aborted && lease();
    async function read() {
      if (!current()) return;
      try {
        const page = await spaceApi.previewArtifact(org, id, version, controller.signal);
        if (!current()) return;
        if (page?.artifact_id !== id || page?.version_id !== version || page?.version_no !== number) {
          setError('space.preview_changed');
          return;
        }
        if (typeof page.html !== 'string' || !page.html || new TextEncoder().encode(page.html).byteLength > 1048576) {
          setError('space.preview_format');
          return;
        }
        const result = await staticDocument(page.html);
        if (current()) setContent(result);
      } catch (e) {
        if (!current()) return;
        const reason = { 403: 'space.preview_denied', 404: 'space.preview_changed', 413: 'space.preview_format',
          415: 'space.preview_format', 451: 'space.preview_blocked' };
        setError(reason[e.status] || 'space.preview_failed');
      }
    }
    void read();
    return () => controller.abort();
  }, [org, id, version, number]);

  const name = title + ' · v' + number;
  return <Modal title={name} open onClose={close} showClose wide className="next-archive-preview">
    <div ref={body} className="next-archive-body">
      {error ? <Note kind="error">
        <p>{t(error)}</p>
        <Button variant="secondary" onClick={() => { close(); reload(); }}>{t('space.art_reload')}</Button>
      </Note> : content ? <>
        <div className="next-archive-tools">
          <span className="small muted">{t('space.preview_hint')}</span>
          {link && <a className="btn btn-ghost" href={link} target="_blank" rel="noopener noreferrer">
            <ExternalLink size={14} aria-hidden="true" />{t('space.preview_interactive')}
          </a>}
        </div>
        <div className="fb-html">
          <HtmlViewport name={name} srcDoc={content} staticPreview />
        </div>
      </> : <div role="status"><Spinner /> {t('space.preview_loading')}</div>}
    </div>
  </Modal>;
}
