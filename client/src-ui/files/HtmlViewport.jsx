import { HTML_SANDBOX } from './html.js';
import { Minus, Plus, ZoomIn } from 'lucide-react';
import { useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { fitViewport, moveViewport, viewports } from './htmlViewport.js';

function gesture(points) {
  const [a, b = a] = points.values();
  return [(a.x + b.x) / 2, (a.y + b.y) / 2, Math.hypot(a.x - b.x, a.y - b.y)];
}

// 沙盒内的事件不会冒泡给预览器。只有调整视角时才在 iframe 上方接管手势。
function PanSurface({ setView }) {
  const points = useRef(new Map()).current;
  function track(e) {
    const rect = e.currentTarget.getBoundingClientRect();
    points.set(e.pointerId, { x: e.clientX - rect.left, y: e.clientY - rect.top });
  }
  function start(e) {
    e.currentTarget.setPointerCapture(e.pointerId);
    track(e);
  }
  function move(e) {
    if (!points.has(e.pointerId)) return;
    const from = gesture(points);
    track(e);
    const to = gesture(points);
    const factor = from[2] && to[2] ? to[2] / from[2] : 1;
    setView(view => moveViewport(view, factor, from, to));
  }
  return <div className="fv-pan" onPointerDown={start} onPointerMove={move} onLostPointerCapture={e => points.delete(e.pointerId)} />;
}

export default function HtmlViewport({ name, src, srcDoc, staticPreview = false }) {
  const { t } = useTranslation();
  const stage = useRef(null);
  const [mode, setMode] = useState('auto');
  const [adjusting, setAdjusting] = useState(false);
  const [view, setView] = useState(null);

  useLayoutEffect(() => {
    const node = stage.current;
    function fit() {
      const { clientWidth, clientHeight } = node;
      if (clientWidth && clientHeight) setView(fitViewport(mode, clientWidth, clientHeight));
    }
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(node);
    return () => observer.disconnect();
  }, [mode]);

  const reset = () => setView(fitViewport(mode, view.width, view.height));
  const zoom = factor => setView(current => moveViewport(current, factor));
  const percent = view && Math.round(view.scale * 100) + '%';
  return (
    <>
      <div className="fv-viewport-tools">
        {adjusting ? (
          <>
            <button type="button" className="btn btn-plain" disabled={view.scale <= view.min} aria-label={t('mermaid.zoom_out')} onClick={() => zoom(1 / 1.5)}><Minus size={16} /></button>
            <output>{percent}</output>
            <button type="button" className="btn btn-plain" disabled={view.scale >= 3} aria-label={t('mermaid.zoom_in')} onClick={() => zoom(1.5)}><Plus size={16} /></button>
            <button type="button" className="btn btn-plain" onClick={reset}>{t('mermaid.fit')}</button>
            <button type="button" className="btn btn-ghost" onClick={() => setAdjusting(false)}>{t('fv.viewport_done')}</button>
          </>
        ) : (
          <>
            <div className="seg seg-xs" role="group" aria-label={t('fv.viewport')}>
              {Object.entries(viewports).map(([key, dimensions]) => (
                <button key={key} type="button" aria-pressed={key === mode} title={dimensions?.join(' × ')}
                  onClick={() => key === mode ? reset() : setMode(key)}>
                  {t(`fv.viewport_${key}`)}
                </button>
              ))}
            </div>
            <button type="button" className="btn btn-plain" disabled={!view} onClick={() => setAdjusting(true)} aria-label={t('fv.viewport_zoom')} title={t('fv.viewport_zoom')}>
              <ZoomIn size={16} />{mode === 'auto' && view?.scale === 1 ? t('fv.viewport_zoom') : percent}
            </button>
          </>
        )}
      </div>
      <div className="fv-viewport" ref={stage}>
        <iframe title={name} sandbox={staticPreview ? '' : HTML_SANDBOX}
          referrerPolicy={staticPreview ? 'no-referrer' : undefined} src={staticPreview ? undefined : src} srcDoc={srcDoc}
          style={view && { width: view.w, height: view.h, transform: `translate(${view.x}px, ${view.y}px) scale(${view.scale})` }} />
        {adjusting && <PanSurface setView={setView} />}
      </div>
    </>
  );
}
