import { readFile, readdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { brotliCompressSync, gzipSync } from 'node:zlib';

// These two functions run inside NSH's runtime.js. Keep them self-contained.
function remoteConsole() {
  try { return window !== window.top && window.top.__llrtc?.proto === 1; }
  catch { return false; }
}

function mountRealm(frame) {
  const url = new URL('../realm.html', import.meta.url).href;
  return new Promise((resolve, reject) => {
    function finish(error) {
      clearTimeout(timer);
      frame.onload = frame.onerror = null;
      if (error) reject(error);
      else resolve();
    }
    const fail = () => finish(Error('Looklook Next could not open its remote runtime.'));
    const timer = setTimeout(fail, 20000);
    frame.onload = () => {
      try {
        // Chromium can still report a null controller on the child at load
        // even though its requests already go through the worker.
        if (!navigator.serviceWorker?.controller || frame.contentWindow.location.href !== url ||
            !frame.contentDocument.querySelector('meta[name="looklook-next-realm"]')) return fail();
        finish();
      } catch { fail(); }
    };
    frame.onerror = fail;
    frame.src = url;
    (document.body ?? document.documentElement).append(frame);
  });
}

// NSH 0.11 creates an about:blank iframe for bootstrap.js and its module
// imports. That document can bypass the RTC service worker. Navigate just
// this iframe to a same-origin empty document before NSH installs its globals.
// Preserve the synchronous mount for ordinary Web and fail the build if NSH
// changes the hook. Never intercept document.createElement or weaken the CSP.
export async function installRtcRealm(bundle) {
  const dirs = (await readdir(bundle)).filter(name => /^browser\.[a-f0-9]{10}$/.test(name));
  if (dirs.length !== 1) throw Error('Expected one NSH browser runtime directory');
  const file = join(bundle, dirs[0], 'runtime.js');
  const original = await readFile(file, 'utf8');
  const append = '(document.body??document.documentElement).append(x)';
  const next = ';let f=x.contentWindow,h;';
  const parts = original.split(append + next);
  if (parts.length !== 2) throw Error('Unsupported NSH 0.11 browser iframe bootstrap');
  const mount = '(' + remoteConsole + ')()?await (' + mountRealm + ')(x):' + append;
  const script = parts[0] + mount + ';if(!x.isConnected)throw Error("App disposed")' + next + parts[1];
  await writeFile(join(bundle, 'realm.html'), [
    '<!doctype html><html><head><meta charset="utf-8">',
    '<meta http-equiv="Content-Security-Policy" content="connect-src \'self\'">',
    '<meta name="referrer" content="no-referrer">',
    '<meta name="looklook-next-realm"></head><body></body></html>',
  ].join(''));
  await writeFile(file, script);
  await writeFile(file + '.gz', gzipSync(script, {level: 7}));
  await writeFile(file + '.br', brotliCompressSync(script));
}
