import test from 'node:test';
import assert from 'node:assert/strict';
import { nextAddress, nextBase, nextProbe, hasNext } from '../../src-ui/shared/nextEntry.js';
import { classicPath } from '../shell/model.ts';

test('opening Next preserves only a verified session and its business device, separately from the RTC host', () => {
  assert.equal(nextAddress({ behind: '/' }), nextBase);
  assert.equal(nextAddress({ behind: '/s/zzzz2222' }), nextBase + '?at=%2Fs%2Fzzzz2222');
  const opts = { behind: '/t/abcd2345', selected: 'pc-1', owner: 'x-guest', host: 'pc-2', multiple: true };
  const url = new URL(nextAddress(opts), 'https://example.invalid');
  assert.equal(url.pathname, nextBase);
  assert.equal(url.searchParams.get('d'), 'pc-2');
  assert.equal(classicPath(url.searchParams.get('at')), '/t/abcd2345?d=x-guest');
  assert.equal(nextAddress({ ...opts, host: 'x-guest' }), null);
  assert.equal(nextAddress({ ...opts, host: '' }), null);
  assert.equal(nextAddress({ ...opts, host: 'a&d=other' }), null);
  assert.equal(nextAddress({ ...opts, owner: null }), nextBase + '?d=pc-2&at=%2F%3Fd%3Dpc-1');
  for (const behind of ['/s/abcd2345?token=key','//example.invalid','/t/abcdef23#key','/files?path=/tmp','/settings','/api/status']) {
    assert.equal(nextAddress({ behind }), nextBase);
  }
});

test('an old SPA fallback cannot pass the probe or count as a launch of a pending hotpatch', async () => {
  const controller = new AbortController();
  const has = html => hasNext(controller.signal, async (url, options) => {
    assert.equal(url, '/static/next/realm.html?no_patch=1');
    assert.equal(url, nextProbe);
    assert.equal(options.cache, 'no-store');
    assert.equal(options.redirect, 'error');
    assert.equal(options.credentials, 'same-origin');
    return new Response(html);
  });
  assert.equal(await has('<html><title>Classic</title></html>'), false);
  const marker = '<meta name="looklook-next-realm">';
  assert.equal(await has(marker), true);
  assert.equal(await hasNext(controller.signal, async () => new Response(null, {status:404})), false);
  await assert.rejects(hasNext(controller.signal, async () => new Response(null, {status:503})));
  controller.abort();
  assert.equal(await has(marker), false);
});

test('only the foreground desktop workspace can receive OS drops, in frame CSS coordinates', async () => {
  const { workspaceDrag } = await import('../shell/web-host.js');
  const origin = 'http://127.0.0.1:1234';
  const win = { __LOOKLOOK_DESKTOP__:true, location:{origin}, devicePixelRatio:2 };
  win.top = win;
  const frame = {
    isConnected: true, getBoundingClientRect: () => ({left:180, top:50}),
    contentWindow: Object.assign(new EventTarget(), {CustomEvent, location:{origin, pathname:'/static/next/w/s/abcd2345'}}),
  };
  const delivered = [];
  frame.contentWindow.addEventListener('ll-file-drag', event => delivered.push(event.detail));
  win.document = {elementFromPoint:(x,y) => x === 250 && y === 230 ? frame : null};
  const paths = ['/local/report.txt'];
  workspaceDrag(win,frame,{x:500,y:460,physical:true,paths});
  workspaceDrag(win,frame,{x:250,y:230,physical:false,paths});
  assert.deepEqual(delivered, [{x:70,y:180,paths},{x:70,y:180,paths}]);
  for (const point of [{x:12,y:12,paths},{}]) workspaceDrag(win,frame,point);
  frame.inert = true;
  workspaceDrag(win,frame,{x:250,y:230,paths});
  frame.inert = false;
  assert.deepEqual(delivered.slice(2), [{},{},{}]);
  frame.contentWindow.location.pathname = '/api/fs/site/preview';
  workspaceDrag(win,frame,{x:250,y:230,paths});
  frame.contentWindow.location = {origin:'https://elsewhere.invalid',pathname:'/static/next/w/'};
  workspaceDrag(win,frame,{x:250,y:230,paths});
  assert.equal(delivered.length,5);
});
