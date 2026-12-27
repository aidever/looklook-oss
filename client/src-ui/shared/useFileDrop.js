import { useLayoutEffect, useRef, useState } from 'react';
import { consoleHost } from './consoleHost.js';
import { ATTACH_MAX } from './chat.js';
import { inspectLocalFile } from './localFiles.js';

export function useFileDrop({ scope, local, busy, addFiles, toast, t, setDropping }) {
  const ref = useRef(null);
  const [checking, setChecking] = useState(false);
  const latest = useRef();
  useLayoutEffect(() => {
    latest.current = { local, busy, addFiles, toast, t };
  });
  useLayoutEffect(() => {
    if (!window.__LOOKLOOK_DESKTOP__ && !consoleHost.desktopFileDrop) return;
    let live = true;
    let pending = false;
    setChecking(false);
    setDropping(false);
    const drag = async ({ detail: { x, y, physical, paths } }) => {
      const scale = physical ? window.devicePixelRatio : 1;
      const hit = x != null && ref.current?.contains(document.elementFromPoint(x / scale, y / scale));
      setDropping(Boolean(hit && !paths));
      if (!hit || !paths) return;
      const warn = key => latest.current.toast(latest.current.t(key, { n: ATTACH_MAX }), 'error');
      if (!latest.current.local) return warn('chat.local_target');
      if (pending || latest.current.busy) return warn('chat.drop_busy');
      if (!paths.length) return warn('chat.local_missing');
      pending = true;
      setChecking(true);
      const results = await Promise.all(paths.slice(0, ATTACH_MAX).map(p => inspectLocalFile(p)));
      if (!live) return;
      pending = false;
      setChecking(false);
      if (!latest.current.local) return warn('chat.local_target');
      if (latest.current.busy) return warn('chat.drop_busy');
      if (paths.length > ATTACH_MAX) warn('chat.attach_too_many');
      for (const key of new Set(results.map(r => r.error).filter(Boolean))) warn(key);
      const valid = results.filter(r => !r.error);
      if (valid.length) latest.current.addFiles(valid);
    };
    window.addEventListener('ll-file-drag', drag);
    return () => {
      live = false;
      window.removeEventListener('ll-file-drag', drag);
    };
  }, [scope, setDropping]);
  return { ref, checking };
}
